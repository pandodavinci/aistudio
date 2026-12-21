# Progress log (resume point)

Read this first when resuming. Update it and commit after every finished piece.

## Done
- P5 GUI skeleton: crates/studio-gui (Rune): generate panel + model picker, sidebar (generations/projects/jobs), track lanes with waveforms/mute/solo/volume/seek, cpal mixer, status bar; `STUDIO_GUI_MOCK=<dir>` mock mode; snapshot-verified, server integration untested.
- P2 separation worker: worker/stems.py (thedeep.flac 248 s -> 6 stems in 29 s wall incl. cold model download; peak VRAM +~1.0 GB; VRAM back to baseline)
- Planning docs (FINDINGS, ARCHITECTURE, ROADMAP); two-step model: generate → import to tracks.

## In progress
- Scaffolding the Cargo workspace (`crates/studio-core`, `studio-engine`, `studio-cli`, `studio-server`, `studio-gui`).

## Next action
- P1: probe the engine protocol (hello / wake / normalize / start) and write `docs/protocol.md`.
- P2 (parallel, Sonnet subagent): `worker/stems.py` + uv env, test on `~/Music/thedeep.flac`.

## Facts learned while building
- Engine output: `<out>/versions/<id>/audio.f32` = interleaved stereo f32, 48 kHz.
- The first model load in the official app took ~4 min (13:02:49 → 13:06:59). Expect slow cold starts.
- P1 engine bridge: `studio generate "…" --duration 30` works (2026-12-21). Cold model load ~150 s,
  music ~53 tok/s (25 tok = 1 s of audio). Unload needed SIGKILL on the group (vLLM); VRAM back to baseline.
- Pluggable `MusicBackend` (crates/studio-engine/src/backend.rs): Flash default; ACE-Step 1.5 listed, not installed.
- P3/P4 server + MCP written (`studiod`, crates/studio-server); compiles; end-to-end test pending.
