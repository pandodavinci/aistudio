# Progress log (resume point)

Read this first when resuming. Update it and commit after every finished piece.

## State: prototype built (2026-12-21); feedback round 2 (song model + player) done, awaiting user test.

## Done (verified)
- P1 engine bridge (`crates/studio-engine/src/flash.rs`): `studio generate "…" --duration 30` works.
  Cold model load ~150 s; music ~53 tok/s (25 tok = 1 s audio). The engine fills ~11.7 GB VRAM.
- Pluggable `MusicBackend` (`backend.rs`): Flash default; ACE-Step 1.5 listed as "not installed".
- P2 separation worker (`worker/stems.py`, uv env): thedeep.flac (248 s) → 6 stems in ~15 s, ~1 GB VRAM.
- P3 `studiod`: REST + WS + job queue; generate → split chain (`then_split`) works;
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

## Feedback round 2 (2026-12-21) — one Song model + player
- User: UI unclear; a finished split showed nothing (it was a new row in "Projects"), so they
  split twice. Now: one Songs list; song view = full-mix waveform on top, tracks below (or a
  "Split into tracks" button that becomes "Splitting… NN%"), bottom player bar with seek.
  Playback = stems mix when split, "Original" toggle for the untouched mix. New songs auto-select.
  Import splits by default (checkbox). Full-mix row has the same left column as the lanes so all
  waveforms line up (user request).
- Server: `songs/<id>/`, `POST /api/songs/{id}/split` (409 if busy/done), events `song`;
  old generations/projects migrated once (duplicates → `legacy/`, nothing deleted).
  The splitter's stage is "loading the splitter" (no more fake "model: loading").
- Verified on a copy of the library (STUDIO_DATA_DIR + STUDIO_PORT=7799, GUI honours STUDIO_PORT):
  migration 4 songs/3 split; split + 409s; import without split; GUI autotests `split`
  (lanes appear by themselves), `play` (3.02 s after 3 s), generate+then_split with the GUI open
  (auto-select, then lanes); MCP list_songs / split_tracks (409) / export. GPU back to baseline.
- Not seen on screen: the layout itself (headless --snap hangs on this machine).

## Export (2026-12-21)
- Export… button in the song view → panel: format (FLAC / MP3 320 / WAV), Full mix + per-track
  chips, folder (default ~/Music/Studio, Browse… = native folder picker), Export N files, result
  line + Open folder. Server `POST /api/songs/{id}/export`; MCP `export` has `format`.
- Verified: thedeep (248 s) mix+6 tracks: FLAC 3.3 s (decoded PCM md5 == source WAV), MP3 4.9 s
  (320 kbps, ID3 title, decodes), WAV 0.06 s; bad track → 400; MCP mp3 subset + bad format error;
  GUI autotest `export` (STUDIO_GUI_EXPORT_DIR) wrote 7 MP3s.
- User couldn't find the button (grey, far right). Now "Export song…" in accent colour right after the
  title; panel checked in a debug-build snapshot.

## Server-only mode + Mac prep (2026-12-21)
- `scripts/run.sh [app|server|gui]` + `scripts/run.ps1` (Windows, untested). studiod: `--port`,
  `--idle-unload` (default 10 min), SIGTERM/console-close graceful stop, clear "port in use" error,
  prints the `claude mcp add` line. App mode reuses a running server and leaves it running.
- Verified (copy of the library, port 7799): server-only + MCP generate_music 10 s → done; idle
  unload after 1 min → VRAM 11588 → 836 MiB; port clash message; app mode attaching to it.
- Found + fixed: warm-up OOM when the desktop used ~900 MiB VRAM → engine LM cache 512 MiB in that
  case (`STUDIO_FLASH_KV_MIB` overrides). Verified: load 74 s, generation OK.
- Mac: engine has an MLX backend (default on Apple silicon, same weights); worker deps now resolve
  for macOS (uv lock: torch 2.16 PyPI; Linux env unchanged); runtime discovery also tries
  ~/.local/share/acemusic on macOS. Nothing run on a Mac.

## Not verified yet
- GUI clicks (Generate, Import, drop, M/S/volume, seek), and hearing playback: needs a human.
- Exit test 3 with a real second Claude Code session: the `claude` CLI sign-in on this machine
  had expired (`claude auth login`). The same calls over raw MCP work.
- Windows: nothing tested. Code is cross-platform (cfg(windows) kill path, uv cu128 torch).

## Known issues / notes
- Linux GUI build needs `libasound2-dev` (cpal/ALSA); installed on this machine.
- Headless `--snap` only works with the debug build (see CLAUDE.md); it never hung, release just ignored it.
- Unload takes ~13 s (shutdown → SIGTERM → SIGKILL: the vLLM child ignores SIGTERM).

## Session end (2026-12-21)
- Pushed to github.com/spacebench/aistudio (main). Name: **SpaceBench AI Studio**.
- README for developers (any OS); `docs/FEATURES.md` lists every feature + verification.
- Engine discovery works without any vendor app (upstream installer or from-source + HF weights);
  verified with an empty HOME. LM precision picked from the weights on disk.

## External review implemented (2026-12-22)
- All 12 findings of `../REVIEW.md` fixed, plus its GPU-free test suite. The rules behind the fixes are in
  ARCHITECTURE.md "Concurrency rules in studiod".
- Beyond the review: Cancel buttons in the GUI (generate, split, import); import/split jobs can be cancelled too; an interrupted `uv sync` of the music
  runtime is redone (`.venv/.studio-complete`), since cancel can now interrupt it.
- Not run: `run.ps1` and every Windows path (no PowerShell or Windows here).

## Roadmap step 1 done (2026-12-22)
- Saved mix with pan, export what you hear, rename/delete, MCP `set_mix` / `rename_song` / `cancel_job`.

## Roadmap steps 2-5 done (2026-12-22)
- Retake, beat grid, loops, MIDI tracks, DAW export, `studio mcp`. Details and measurements in ROADMAP.md.
- Songs made before today can't be retaken (their checkpoints were not kept).

## Synth, drum machine, editors, drums to MIDI (2026-12-22)
- ROADMAP steps 6 and 7. SoundFonts are now optional; new tracks use the built-in sounds.

## MCP as the second interface (2026-12-22)
- ROADMAP step 8; principle at the top of ARCHITECTURE.md.

## Effects on every track (2026-12-22)
- ROADMAP 8b. Presets tuned by measurement on real vocals and drums.

## Finishing, sections, games, samples, sharing (2026-12-22)
- Whole-mix effects and curves; sections and arranging; game layers; samples; self-starting app; package and CI files.

## Next action
- Review by another model (start with FEATURES.md, "How to review"). Then its findings.
- The user makes a complete song and works with Claude Code beside the app.
