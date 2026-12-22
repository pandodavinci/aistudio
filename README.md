# SpaceBench AI Studio

A local music studio for open music-generation models: generate songs, split them into tracks,
play and export them, from a desktop app or from other agents over MCP. The default model is
**ACE Music V1 Flash**; any other model plugs in as a backend (`MusicBackend` in
`crates/studio-engine`).

It has three parts:
- **`studiod`**, a Rust server that owns the GPU and runs one job at a time.
- **`studio-gui`**, a desktop app built with [Rune](https://github.com/anomalyco/rune).
- **an MCP endpoint**, served by `studiod`.

## What works today

1. **Generate:** a song from a prompt, with optional lyrics, duration, bpm, key and seed. The model
   loads into the GPU on first use and shows live progress.
2. **Swappable models:** each model is a backend; the app lists which ones can run on the machine.
3. **Song library:** generated and imported songs in one list. Import any audio file.
4. **Split into tracks:** vocals, drums, bass, guitar, piano, other. It can be chained after a
   generation, and a song can't be split twice.
5. **Export:** FLAC, MP3 (320 kbps) or WAV, for the full mix and/or chosen tracks. No ffmpeg
   needed; more formats can be added.
   Also a seamless loop of any part, or a DAW bundle (stems on the bar grid, tempo and key in the
   file names, MIDI tracks as `.mid`).
6. **Mix, loop, retake:** volume, pan, mute, solo and effects (EQ, compressor, warmth,
   width, echo, reverb) saved with the song; a beat grid measured from the
   audio; loop any part; keep a song up to the playhead and generate a new ending.
   Any setting can change over the song, and the whole mix has effects of its own.
   - **Sections:** intro, verse, chorus… found, named and put in a new order.
   - **For games:** one song as layers that loop together, from calm to boss (OGG, with a how-to).
7. **Notes, synth and drum machine:** turn a stem (drums too) into notes, write your own in a note editor or
   step grid, or let an agent compose. Played by a built-in waveform synth and drum machine, every
   parameter adjustable, the same on every OS. No sample files needed, but your own
   samples can be used in the drum machine.
8. **MCP for agents:** everything above, live in the open app.
9. **Server modes:** app (server + GUI), server only (MCP), or GUI only. The GPU is freed after
   10 idle minutes and on exit.
10. **GUI:**
   - full-mix waveform with the track lanes aligned under it;
   - mute, solo and volume per track;
   - player bar with seek, and an "Original" A/B toggle;
   - split progress shown in place;
   - export panel;
   - new songs select themselves.
11. **Logs and test hooks:** GUI, server and engine logs; GUI autotests; offline mock mode; headless
   screenshots.
12. **CLI and REST API** for development.

Details, code pointers and how each feature was verified: [docs/FEATURES.md](docs/FEATURES.md).

**Status: prototype.** It works end to end on Linux with an NVIDIA GPU. Windows and macOS are
tested and built on GitHub, but nobody has used the app there yet.

**Download:** ready-made versions for the three systems are on the
[Releases page](https://github.com/spacebench/aistudio/releases); unpack, start `studio-gui`,
nothing else to install. The first song downloads about 9 GB. They are not signed, so Windows and
macOS warn before the first start. What each version can do: [CHANGELOG.md](CHANGELOG.md).

```
studio-gui ──HTTP/WebSocket──┐
other agents ──MCP (/mcp)────┤
                             ▼
                  studiod (Rust, 127.0.0.1:7777)
             ┌───────────────┴─────────────────────────┐
  acemusic engine (Python, stdio JSON)        stem worker (Python, uv, worker/)
  prompt → song, ~12 GB VRAM                  song → 6 tracks, ~1 GB VRAM
```

## Requirements

For the downloads: only the hardware below. The rest of the list is for building Studio yourself.

| | Linux | Windows | macOS |
|---|---|---|---|
| Hardware | NVIDIA GPU, 12 GB (tested: RTX 3060) | NVIDIA GPU, 12 GB | Apple Silicon, 16 GB+ (engine uses MLX) |
| Status | tested | untested | untested |

- **Rust**: recent stable (edition 2024).
- **A C compiler**: the MP3 encoder builds LAME.
  - Linux: `build-essential`.
  - Windows: MSVC Build Tools.
  - macOS: Xcode Command Line Tools.
- **[uv](https://docs.astral.sh/uv/)**: the stem-separation worker's Python environment.
- **ffmpeg**: nothing to do. Studio uses yours, or gets its own with the worker's environment.
- **Linux only**: ALSA headers. That's `libasound2-dev` on Debian/Ubuntu, `alsa-lib-devel` on Fedora.
- **The music engine and weights:** downloaded automatically on first generation into Studio's data folder (plan for ~10 GB for the 8-bit weights + Python runtime).

### The default model: ACE Music V1 Flash

AI Studio does not bundle weights in the repository. On the first generation, Studio automatically:
1. Prepares its own `uv`-managed Python environment in `worker/music/` (pulling the open-source `acemusic` engine package — no external installer or separate repo clone needed).
2. Downloads only the weights needed for your GPU from Hugging Face
   ([`ACE-Music/ACE-Music-V1-Flash`](https://huggingface.co/ACE-Music/ACE-Music-V1-Flash)) into
   `<data>/models/ace-music-flash/`:
   - Linux/Windows NVIDIA: `dit/`, `decoder/`, `lm-int8/` (~8.6 GiB).
   - macOS (Apple Silicon): MLX weights.
   - `STUDIO_FLASH_BITS` overrides the LM precision (`4`, `8`, or `16`).
   - `STUDIO_FLASH_PYTHON` and `STUDIO_FLASH_MODELS` can still override the runtime and models folder if you want to point at a custom install.

The weights are under the *ACE Music v1 Flash Community License*: read it before using
generated music commercially.

## Setup

```sh
git clone git@github.com:spacebench/aistudio.git && cd aistudio
cargo build --release           # studiod, studio-gui, studio (CLI)
target/release/studio models    # expect "ace-music-flash  available"
```

Both Python workers (`worker/` for stem separation and `worker/music/` for ACE Music V1 Flash) are
installed lazily by `uv` on first use and share the same pinned `torch` + CUDA build via `uv`'s
hardlink cache. The first split also downloads the separation model (~55 MB).

## Run

```sh
scripts/run.sh            # server + GUI; closing the GUI stops a server it started
scripts/run.sh server     # server only, no window (for MCP use)
scripts/run.sh gui        # GUI only, attaches to a running server
```

On Windows, use `.\scripts\run.ps1` with the same modes.

Server options:
- `--port N`: default 7777, or set `STUDIO_PORT`.
- `--idle-unload MIN`: free the GPU after MIN idle minutes. Default 10; 0 = never.

Timings on an RTX 3060:
- The first generation loads the model, which takes about 1.5 minutes.
- After that, songs generate faster than real time.
- Splitting a 4-minute song takes about 30 seconds.

### From another agent (MCP)

With the server running:
```sh
claude mcp add --transport http studio http://127.0.0.1:7777/mcp
# or, to have the agent start the server by itself (after `cargo build --release`):
claude mcp add studio -- "$PWD/target/release/studio" mcp
```

**Claude Desktop** has to be told once where Studio is: Settings → Developer → Edit Config, add this with the path of your
Studio folder, and restart Claude. On Windows, write each `\` of the path twice.
```json
{ "mcpServers": { "studio": { "command": "C:\\Users\\you\\studio-windows\\studio.exe", "args": ["mcp"] } } }
```
From then on: open Studio, open Claude, and ask it to help you make a song.

Tools:
- Songs: `generate_music`, `import_audio`, `split_tracks`, `retake_song`, `list_songs`, `describe_song`, `rename_song`, `set_sections`, `arrange_song`, `export`, `game_layers`
- See and play: `get_view`, `show`, `play`, `pause`, `set_loop`, `listen`, `undo`, `redo`
- Mix and notes: `set_mix`, `set_effects`, `automate`, `add_sample`, `write_beat`, `extract_midi`, `create_midi_track`, `get_midi_track`, `edit_midi_track`, `delete_midi_track`, `list_sounds`, `set_sound`
- Jobs and GPU: `get_job`, `cancel_job`, `list_models`, `unload_models`

Jobs are asynchronous: start a job, then poll `get_job`. To call one tool by hand:
`python3 scripts/mcp_call.py <tool> '<json>'`.

### CLI (no server)

```sh
target/release/studio generate "lo-fi piano, rainy night" --duration 30 --out test.wav
target/release/studio import song.flac --out stems/
```

## Layout

| Path | What |
|---|---|
| `crates/studio-core` | Shared types (`Song`, `Job`, `Event`, `ExportRequest`, …) |
| `crates/studio-engine` | Music backends (`MusicBackend`), `acemusic` bridge, process isolation, stem worker wrapper, FLAC/MP3 encoders |
| `crates/studio-server` | `studiod`: job queue, song library, REST/WebSocket ([docs/api.md](docs/api.md)), MCP |
| `crates/studio-gui` | Desktop app (Rune + cpal) |
| `crates/studio-cli` | `studio` dev CLI |
| `worker/` | `stems.py` (stem separation via `audio-separator`, `htdemucs_6s`) and `music/` (self-contained ACE Music V1 Flash runtime + Hugging Face weight downloader) |
| `scripts/` | `run.sh`, `run.ps1`, `mcp_call.py` |

**Data folder.** `studiod` prints its location at startup. Override it with `STUDIO_DATA_DIR`.
Defaults:
- Linux: `~/.local/share/spacebench/aistudio`
- Windows: `%LOCALAPPDATA%\spacebench\aistudio`
- macOS: `~/Library/Application Support/spacebench/aistudio`

Inside it:
- `models/` holds downloaded weights (`ace-music-flash/`, `separator/`).
- `songs/<id>/` holds `song.json`, `audio.flac` and `stems/*.flac`.
- `logs/` holds:
  - `studiod.log`: requests, jobs, model load/unload.
  - `gui.log`: every click and event.
  - `flash-engine.log`: the engine.

Read the logs first when something goes wrong.

## Development

- **GUI checks.** Rune's `--snap` and `--script` exist only in **debug** builds.
  - `STUDIO_GUI_MOCK=<dir>` renders an offline layout.
  - `STUDIO_GUI_AUTOTEST=generate|split|play|export` presses the real buttons against a running
    server.
- **Isolated test instance**: set `STUDIO_DATA_DIR` and `STUDIO_PORT`.
- **Project rules for agents**: [CLAUDE.md](CLAUDE.md).
  - Free the GPU after tests.
  - Keep Unix and Windows code paths in sync.
  - Never commit audio or weights.
- **Docs**:
  - [docs/FEATURES.md](docs/FEATURES.md): features, verification, known gaps.
  - [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): design and platforms.
  - [docs/FINDINGS.md](docs/FINDINGS.md): what the model can do.
  - [docs/ROADMAP.md](docs/ROADMAP.md): the plan.
  - [docs/PROGRESS.md](docs/PROGRESS.md): the session log.

## License

AI Studio's own code has no license yet. Third-party pieces:
- `acemusic` engine: Apache-2.0.
- ACE Music weights: Community License.
- LAME: LGPL, statically linked.
- audio-separator: MIT.
