# Studio (working name)

A local music-generation studio for **ACE Music V1 Flash**: a Rust server that owns the GPU,
a [Rune](https://github.com/anomalyco/rune) desktop GUI (Linux + Windows; macOS in progress) showing each song as separate
tracks, and an MCP endpoint so other agents/projects can generate music.

Two ways in: **generate** a song from a prompt, or **import** your own audio (FLAC/WAV/MP3/OGG).
Either way it is separated into tracks (vocals, drums, bass, guitar, piano, other).

Status: **prototype working** (see `docs/PROGRESS.md` for what is verified).

## Try it (Linux)

One-time setup:
```bash
sudo apt install libasound2-dev      # audio output headers for the GUI (cpal)
uv sync --project worker             # separation worker env (torch + audio-separator)
```
The music model uses the runtime + weights already installed by ACE Music under
`~/.local/share/acemusic/` (override with `STUDIO_FLASH_PYTHON` / `STUDIO_FLASH_MODELS`).

Run it (Windows: `.\scripts\run.ps1` with the same modes):
```bash
scripts/run.sh            # app: server + GUI (closing the GUI stops a server it started)
scripts/run.sh server     # server only, for MCP clients — no window
scripts/run.sh gui        # GUI only, connects to a running server
```
Options: `--port N` (default 7777), `--idle-unload MIN` (free the GPU after MIN idle minutes,
default 10, 0 = never). Starting the app while a server runs just attaches the GUI to it.
First generation loads the model (~2–3 min); after that a 30 s song takes ~30 s.
"Unload model" in the status bar, or quitting, frees the GPU.

Use it from Claude Code in any other project (with the server running, e.g. `scripts/run.sh server`):
```bash
claude mcp add --transport http studio http://127.0.0.1:7777/mcp
```
Then ask e.g. *"generate a 60 s menu theme and export it to assets/music"*.

Dev tools: `target/release/studio generate "…" --duration 30` / `studio import file.flac`
(no server), `scripts/mcp_call.py <tool> '<json args>'` (call one MCP tool).

- [docs/FINDINGS.md](docs/FINDINGS.md): what the model can and can't do
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): server / engine / GUI / MCP design
- [docs/ROADMAP.md](docs/ROADMAP.md): phased plan
- [docs/PROTOTYPE.md](docs/PROTOTYPE.md): every implemented feature, how it was verified, known gaps (for review)
