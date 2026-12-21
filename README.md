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
6. **MCP for agents:** generate, import, split, poll jobs, list songs and models, export, unload.
7. **Server modes:** app (server + GUI), server only (MCP), or GUI only. The GPU is freed after
   10 idle minutes and on exit.
8. **GUI:**
   - full-mix waveform with the track lanes aligned under it;
   - mute, solo and volume per track;
   - player bar with seek, and an "Original" A/B toggle;
   - split progress shown in place;
   - export panel;
   - new songs select themselves.
9. **Logs and test hooks:** GUI, server and engine logs; GUI autotests; offline mock mode; headless
   screenshots.
10. **CLI and REST API** for development.

Details, code pointers and how each feature was verified: [docs/PROTOTYPE.md](docs/PROTOTYPE.md).

**Status: prototype.** It works end to end on Linux with an NVIDIA GPU. Windows and macOS have
code paths but have never been run.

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
- **ffmpeg** on `PATH`: needed to import audio files.
- **Linux only**: ALSA headers. That's `libasound2-dev` on Debian/Ubuntu, `alsa-lib-devel` on Fedora.
- **The music engine and weights.** See the next section. Plan for about 20 GB of disk.

### The default model: ACE Music V1 Flash

AI Studio does not bundle models. Its default backend drives the open-source `acemusic` Python
engine with the weights from Hugging Face
([`ACE-Music/ACE-Music-V1-Flash`](https://huggingface.co/ACE-Music/ACE-Music-V1-Flash)).
Install them one of two ways.

**A. Upstream's installer (simplest).** It installs the `acemusic` command, prepares its Python
environment for your GPU (`acemusic setup`) and downloads the weights it needs
(`acemusic download`):
```sh
curl -fsSL https://github.com/ACE-Music/ACE-Music-V1-Flash/releases/latest/download/install.sh | sh     # Linux, macOS
irm https://github.com/ACE-Music/ACE-Music-V1-Flash/releases/latest/download/install.ps1 | iex          # Windows
```
AI Studio then finds everything in `~/.local/share/acemusic/` (`runtime/` and `models/`) with no
configuration. On Windows it also looks in `%LOCALAPPDATA%\acemusic`.

**B. From source.** Clone [ACE-Music-V1-Flash](https://github.com/ACE-Music/ACE-Music-V1-Flash)
and follow its [install guide](https://github.com/ACE-Music/ACE-Music-V1-Flash/blob/main/docs/INSTALL.md)
(`uv sync` with the extra for your platform). Download the weights with
`hf download ACE-Music/ACE-Music-V1-Flash --local-dir <models>`. Then tell AI Studio where both are:
```sh
export STUDIO_FLASH_PYTHON=/path/to/ACE-Music-V1-Flash/.venv/bin/python   # or upstream's ACEMUSIC_PYTHON
export STUDIO_FLASH_MODELS=/path/to/models                                # contains dit/, decoder/, lm-int8/ …
```

AI Studio picks the language-model precision from what is in the models folder:
- `lm-int8` → 8-bit, `lm-int4` → 4-bit, `lm` → 16-bit.
- On macOS, the MLX weights.
- `STUDIO_FLASH_BITS` overrides the choice.

The weights are under the *ACE Music v1 Flash Community License*: read it before using
generated music commercially.

## Setup

```sh
git clone git@github.com:spacebench/aistudio.git && cd aistudio
uv sync --project worker        # stem worker env: CUDA PyTorch on Linux/Windows, regular on macOS
cargo build --release           # studiod, studio-gui, studio (CLI)
target/release/studio models    # expect "ace-music-flash  available"; otherwise it says what is missing
```

The first split downloads the separation model, about 55 MB.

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
```

Tools:
- `generate_music`
- `import_audio`
- `split_tracks`
- `get_job`
- `list_songs`
- `list_models`
- `export` (flac/mp3/wav into any folder)
- `unload_models`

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
| `worker/` | `stems.py`: stem separation (audio-separator, htdemucs_6s) |
| `scripts/` | `run.sh`, `run.ps1`, `mcp_call.py` |

**Data folder.** `studiod` prints its location at startup. Override it with `STUDIO_DATA_DIR`.
Defaults:
- Linux: `~/.local/share/studio`
- Windows: `%LOCALAPPDATA%\studio`
- macOS: `~/Library/Application Support/studio`

Inside it:
- `songs/<id>/` holds `song.json`, `audio.wav` and `stems/*.wav`.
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
  - [docs/PROTOTYPE.md](docs/PROTOTYPE.md): features, verification, known gaps.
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
