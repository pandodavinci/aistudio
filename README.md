# SpaceBench AI Studio

A music studio that runs on your own computer. Generate songs with an open AI model, split them into tracks,
edit, mix and export them. Use the desktop app, or let an AI agent such as Claude work in it with you.

- **Make:** songs from a description and lyrics, or import your own audio. Keep the start of a song and generate a
  new ending.
- **Split:** vocals, drums, bass, guitar, piano and other.
- **Edit:** turn a track into notes, write your own, and play them with a built-in synth and drum machine.
- **Mix:** volume, pan and effects on every track and on the whole song; any setting can change over time.
- **Arrange:** find the sections of a song and put them in a new order.
- **Export:** FLAC, MP3, OGG or WAV; seamless loops; stems and MIDI for a DAW; layers for games.

This is a prototype. It is used on Linux with an NVIDIA card. Windows and macOS versions are built and tested
automatically, but nobody has used them by hand yet.

## Install

Download it from the [Releases page](https://github.com/spacebench/aistudio/releases), unpack it and start
`studio-gui`. There is nothing else to install.

- **Making songs** needs an NVIDIA card with 12 GB, or a Mac with Apple silicon and 16 GB.
- **The first song** downloads about 9 GB and takes a while. After that, loading the model takes about 1.5 minutes, and
  songs are made faster than they play (measured on an RTX 3060).
- **Windows** warns at the first start, because the program is not signed.
- **macOS** refuses to open it, for the same reason. Allow the folder once in Terminal, then start `studio-gui`:
  `xattr -dr com.apple.quarantine /path/to/studio-mac`

## Use it with an AI agent

An agent can do what you can do in the app, and you see and hear it live. Its changes can be undone.

**Claude Code**, once:

```sh
claude mcp add studio -- "/path/to/studio-folder/studio" mcp
```

**Claude Desktop:** Settings → Developer → Edit Config, add this, and restart Claude. On Windows the program is
`studio.exe`, and each `\` in the path is written twice.

```json
{ "mcpServers": { "studio": { "command": "/path/to/studio-folder/studio", "args": ["mcp"] } } }
```

Then open Studio and ask for what you want: "make a calm folk song", "make this bass warmer", "add a drum beat".

## Build it yourself

You need a recent stable [Rust](https://rustup.rs), [uv](https://docs.astral.sh/uv/) and a C compiler
(`build-essential`, MSVC Build Tools or the Xcode Command Line Tools). On Linux also the ALSA headers
(`libasound2-dev` or `alsa-lib-devel`).

```sh
git clone https://github.com/spacebench/aistudio.git && cd aistudio
scripts/run.sh            # the app and its server
scripts/run.sh server     # only the server, for agents
scripts/run.sh gui        # only the app, for a server that is running
```

On Windows: `.\scripts\run.ps1`, with the same words. Options for the server:

- `--port N`: default 7777.
- `--idle-unload MIN`: free the GPU after this many minutes without a job. Default 10; 0 = never.

## Your files

Songs, models and logs are in one folder. Set `STUDIO_DATA_DIR` to use another one.

| System | Folder |
|---|---|
| Linux | `~/.local/share/spacebench/aistudio` |
| Windows | `%LOCALAPPDATA%\spacebench\aistudio` |
| macOS | `~/Library/Application Support/spacebench/aistudio` |

If something goes wrong, look in `logs/`: `gui.log` (the app), `studiod.log` (the server) and `flash-engine.log` (the
music model).

## For developers

- [ARCHITECTURE.md](docs/ARCHITECTURE.md): how it is built, and the rules the code relies on
- [FEATURES.md](docs/FEATURES.md): every feature, where it is in the code, how it was checked, known limits
- [api.md](docs/api.md): the HTTP API
- [ROADMAP.md](docs/ROADMAP.md): what comes next
- [CLAUDE.md](CLAUDE.md): rules for agents that work on the code

`cargo test --workspace` needs no GPU, model or sound card.

## License

Studio is under the [MIT license](LICENSE). What it uses has licenses of its own:

- **ACE Music V1 Flash weights:** ACE Music v1 Flash Community License. Read it before you use generated music
  commercially.
- **LAME** (MP3): LGPL, linked statically.
- **`acemusic` engine** and **basic-pitch:** Apache-2.0. **audio-separator:** MIT.
