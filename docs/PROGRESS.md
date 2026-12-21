# Progress log (resume point)

Read this first when resuming. Update it and commit after every finished piece.

## State: prototype built (2026-12-21). Waiting for the user's evaluation (go / no-go).

## Done (verified)
- P1 engine bridge (`crates/studio-engine/src/flash.rs`): `studio generate "…" --duration 30` works.
  Cold model load ~150 s; music ~53 tok/s (25 tok = 1 s audio). The engine fills ~11.7 GB VRAM.
- Pluggable `MusicBackend` (`backend.rs`): Flash default; ACE-Step 1.5 listed as "not installed".
- P2 separation worker (`worker/stems.py`, uv env): thedeep.flac (248 s) → 6 stems in ~15 s, ~1 GB VRAM.
- P3 `studiod`: REST + WS + job queue; generate → import chain (`then_import`) works;
  before an import it unloads Flash if free VRAM < 2.5 GB (it does, on 12 GB).
- P4 MCP `/mcp`: 8 tools; verified with raw JSON-RPC (`scripts/mcp_call.py`): generate, get_job,
  export of a generation and of chosen stems into a folder.
- P5 GUI (Rune, `crates/studio-gui`): renders lanes/waveforms (headless snapshot, mock mode);
  real window connects to studiod and receives the library; audio stream opens at 48 kHz.
- Exit test 5: stopping studiod mid-generation → VRAM 11716 → 433 MiB, no leftover process.

## Feedback round 1 (2026-12-21) — fixed
- "Generate does nothing": the request did reach the server, but the GUI gave no visible feedback
  during the ~2 min model load, and closing the GUI (run.sh) stopped the server, killing the job.
  Fix: status line under the prompt (stage + elapsed + "first time ~2 min"), "Generating…" button,
  clearer server errors. Verified with STUDIO_GUI_AUTOTEST in the real window: done in ~2 min.
- Lyrics box overflow: now `rune::auto_grow(…, 3, 8)` (grows to 8 lines, then scrolls). Not yet
  seen on screen (headless snapshot needs an active display).
- Logs: gui.log + studiod.log in ~/.local/share/studio/logs (see CLAUDE.md).
- Shutdown 15 s → 4.5 s, terminal is quiet, run.sh says "Stopping… / Stopped."

## Not verified yet
- GUI clicks (Generate, Import, drop, M/S/volume, seek), and hearing playback: needs a human.
- Exit test 3 with a real second Claude Code session: the `claude` CLI sign-in on this machine
  had expired (`claude auth login`). The same calls over raw MCP work.
- Windows: nothing tested. Code is cross-platform (cfg(windows) kill path, uv cu128 torch).

## Known issues / notes
- Linux GUI build needs `libasound2-dev` (cpal/ALSA). Without sudo we built with a pkg-config shim.
- Headless `--snap` hangs when the server is online (virtual time vs network threads); use mock mode.
- GUI lane width is fixed (820 pt); no window-resize scaling.
- Unload takes ~13 s (shutdown → SIGTERM → SIGKILL: the vLLM child ignores SIGTERM).

## Next action
- User evaluates with `scripts/run.sh`. Then pick polish phase (ROADMAP "After a go").
