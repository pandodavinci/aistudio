# Architecture (proposal: not built yet)

```
┌──────────────┐   HTTP + WebSocket    ┌─────────────────────────────────────┐
│  GUI (Rust)  │ ────────────────────▶ │  studio-server (Rust, axum, tokio)  │
└──────────────┘                       │                                     │
┌──────────────┐   MCP (stdio / HTTP)  │  • job queue + library (SQLite)     │
│ Claude / any │ ────────────────────▶ │  • model manager (download, verify) │
│  MCP client  │                       │  • GPU residency (load/idle-unload) │
└──────────────┘                       │  • worker supervisor                │
                                       └───────────────┬─────────────────────┘
                                                       │ JSON Lines over stdio
                                                       │ (own process group / Job Object)
                                       ┌───────────────▼─────────────────────┐
                                       │  Python engine (acemusic, via uv)   │
                                       │  LM → ABC → tokens → DiT → decoder  │
                                       └─────────────────────────────────────┘
```

## Cargo workspace

| Crate | Role |
|---|---|
| `crates/studio-core` | Shared types: `GenerationRequest`, `Job`, `Song`, events. Serde. No I/O. |
| `crates/studio-engine` | Spawns and supervises the Python engine, speaks its JSON Lines protocol, kills the whole process group on unload, checks VRAM with NVML. |
| `crates/studio-server` | `studiod` binary: axum REST + WebSocket (progress, streamed PCM), job queue, SQLite library, model downloads (hf-hub), idle-unload timer. Also serves MCP over streamable HTTP at `/mcp`. |
| `crates/studio-mcp` | `studio-mcp` binary: stdio MCP shim for Claude Code (`claude mcp add studio -- studio-mcp`). Starts `studiod` if needed and forwards to it. |
| `crates/studio-gui` | Desktop GUI. A client of the server only, so it never touches the GPU. |

## Key design rules

1. **The GPU belongs to the server, not to the GUI.** Closing the GUI never leaves
   VRAM behind: the server unloads after N minutes idle (configurable), on
   `POST /models/unload`, and on shutdown.
2. **Lazy everything.** Weights download on first use (only the variant the GPU
   needs). They load into VRAM on the first generation, not at startup.
3. **One server, many clients.** The GUI, the MCP shim and scripts all use the
   same API, so a Claude session in a game project can queue music while the
   GUI shows it.
4. **Python is an implementation detail.** The server installs a pinned engine env
   with `uv` (Linux and Windows) on first run. Later we can swap in the
   C++ backend behind the same `studio-engine` trait.

## MCP tools (draft)

| Tool | Purpose |
|---|---|
| `generate_music` | caption, lyrics?, instrumental?, duration, bpm, key, seed → `job_id` |
| `get_job` | status, progress, plan, ABC score, output path |
| `list_songs` / `get_song` | browse the library |
| `export_song` | write WAV/OGG/FLAC (+ optional MIDI from ABC) to a target folder, e.g. a game's `assets/music/` |
| `retake` | regenerate from T seconds, or from an edited score |
| `separate_stems` | (phase 4) vocals/drums/bass/other |
| `unload_models` | free the GPU now |

From MCP, the calling Claude writes the lyrics itself, so no lyrics model is needed there.

## Lyrics

Flash does not write lyrics. A pluggable `LyricsProvider`:
- **Local**: a small instruct LLM through llama.cpp / Ollama (loaded only while writing, then unloaded).
- **Cloud (optional)**: an LLM API key, if you want better lyrics.
- **MCP**: the calling agent writes them.

Experiment: try prompting Flash's own Qwen3.5 LM for lyrics. It is fine-tuned,
so the result is probably poor, but it would need no extra model.
