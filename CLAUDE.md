# SpaceBench AI Studio: notes for Claude

- **Core principle: the server is the studio; the GUI and MCP are equal interfaces to it.** Write an action in the
  server once, then expose it in both (see ARCHITECTURE.md). Never put logic in only one interface.
- **Keep `docs/FEATURES.md` current**: every feature added, changed or removed is updated there in the same commit
  (what, where, how verified, what is not). Reviewers, including other models, rely on it. Plans go in ROADMAP.md only.
- Read `docs/ARCHITECTURE.md` (decisions + engine gotchas) and `docs/ROADMAP.md` before coding.
- Priority: a **working end-to-end prototype (server + MCP + GUI) fast**; polish later. Must stay portable to Linux **and** Windows
  (no Unix-only APIs outside `cfg(unix)` blocks; every process-kill path has a `cfg(windows)` twin).
- GUI is Rune (`github.com/anomalyco/rune`), pinned to one `dev` rev in the workspace `Cargo.toml`.
  Check UI changes headlessly (`--snap out.png`) before saying they work.
- Never leave models on the GPU: after any test run that started the engine, check `nvidia-smi`
  and stop only the processes we started.
- Dev engine: the `acemusic` runtime venv and weights under `~/.local/share/acemusic/` (upstream installer or app;
  override with STUDIO_FLASH_PYTHON / ACEMUSIC_PYTHON, STUDIO_FLASH_MODELS, STUDIO_FLASH_BITS). Don't modify them.
- Never commit weights or audio (see `.gitignore`).
- **When the user reports a problem, read the logs first** (each launch starts with a
  `===== … session start =====` line): `~/.local/share/spacebench/aistudio/logs/gui.log` (every click, request,
  result, server event), `studiod.log` (every HTTP request, job transition, model load/unload),
  `flash-engine.log` (the Python engine), and `songs/<id>/separate.log` (stem worker).
- **Snapshots need the DEBUG build**: Rune's `--snap/--tree/--script` flags exist only in debug
  builds (release needs the `tooling` feature); a release binary ignores them and opens a real
  window (looks like a hang). Use:
  `STUDIO_GUI_MOCK=<dir with source.wav + stems/> target/debug/studio-gui --snap out.png --size 1400x900 --settle`
  and `--script s.json --snap out.png --at 1.0` to click by element key first. Look at the PNG.
- `cargo test` (seconds, no GPU or weights): job queue, cancel, crash recovery, export, library, GUI
  state. Add a case for every bug fixed. Fakes: `studio-engine/tests/fake_engine.py`,
  `studio-server/src/tests.rs`.
- Behaviour against a live server: `STUDIO_GUI_AUTOTEST=generate|split|play|export` and read gui.log.
