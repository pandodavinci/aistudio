# Versions

What each version can do, in plain words. Where things live in the code, how each was checked, and the known limits:
[docs/FEATURES.md](docs/FEATURES.md). What comes next: [docs/ROADMAP.md](docs/ROADMAP.md).

## Unreleased

Fixes after a code review.
- **Sound:** no bursts from muted tracks while a fader is dragged; the same sound on 44.1 and 96 kHz devices; loops up to
  the very end of a song go on; drum hits before the first bar no longer pile up on it; old echoes don't burst out when a
  track comes back.
- **Nothing is lost:** notes and mixes that could not be saved are kept and sent again, also when you close the editor or
  go to another song.
- **Server:** stops at once with an agent connected; undoing a beat grid works on songs that had none; exports are safe
  while notes change.
- **Windows:** the engine ends with the server even after a crash, and no console windows flash (untested there).

## 0.1.0 (2026-12-22): the first version

A music studio on your own computer. The app and an AI agent (Claude Code, over MCP) are two equal ways to use it.

**Make music**
- Generate songs with lyrics (ACE Music V1 Flash, an open model), or import your own audio.
- Split a song into vocals, drums, bass, guitar, piano and other.
- Retake: keep the start of a song, generate a new ending.

**Edit it**
- Turn any track into notes, drums included.
- Note editor, drum step grid, undo.
- A synth and a drum machine with every parameter open; your own samples in the drum machine.

**Shape the sound**
- Volume, pan, mute, solo.
- EQ, compressor, warmth, width, echo and reverb, on each track and on the whole mix, with presets.
- Any setting can change over the song.

**Structure it**
- Measured tempo and bar lines, loops.
- Sections (a first guess, to correct by hand) and new arrangements of them.

**Use it**
- Export as FLAC, MP3, OGG or WAV; as loops without a gap; for a DAW, with MIDI files.
- Game layers: one song as loops that play together, from calm to boss.

**With an agent**
- 37 tools: it sees what is open, plays, measures sounds and edits; its edits can be undone.

**On disk**
- Songs are stored as FLAC, without loss: a split 4-minute song takes about 100 MB instead of 320. Songs from
  before are converted when the server starts, and every sample is compared before an old file is deleted.

**To install**
- Download, unpack, start `studio-gui`. Nothing else to install; the first song downloads about 9 GB.
- MIT license.

**Tried on**
- Linux with an NVIDIA card: everything.
- Windows and macOS: tested and built automatically on GitHub. Nobody has used the app there yet, and making and
  splitting songs is untried there.
