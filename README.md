# Studio (working name)

A local music-generation studio for **ACE Music V1 Flash**: a Rust server that owns the GPU,
a [Rune](https://github.com/anomalyco/rune) desktop GUI (Linux + Windows) showing each song as separate
tracks, and an MCP endpoint so other agents/projects can generate music.

Two ways in: **generate** a song from a prompt, or **import** your own audio (FLAC/WAV/MP3/OGG).
Either way it is separated into tracks (vocals, drums, bass, guitar, piano, other).

Status: **planning done, prototype next** (see the exit test in the roadmap). Nothing is built yet.

- [docs/FINDINGS.md](docs/FINDINGS.md): what the model can and can't do
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): server / engine / GUI / MCP design
- [docs/ROADMAP.md](docs/ROADMAP.md): phased plan
