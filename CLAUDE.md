# Studio: notes for Claude

- Read `docs/ARCHITECTURE.md` (decisions + engine gotchas) and `docs/ROADMAP.md` before coding.
- Priority: a **working end-to-end prototype (server + MCP + GUI) fast**; polish later. Must stay portable to Linux **and** Windows
  (no Unix-only APIs outside `cfg(unix)` blocks; every process-kill path has a `cfg(windows)` twin).
- GUI is Rune (`github.com/anomalyco/rune`), pinned to one `dev` rev in the workspace `Cargo.toml`.
  Check UI changes headlessly (`--snap out.png`) before saying they work.
- Never leave models on the GPU: after any test run that started the engine, check `nvidia-smi`
  and stop only the processes we started.
- Dev engine: the official app's runtime venv and weights under `~/.local/share/acemusic/`. Don't modify them.
- Never commit weights or audio (see `.gitignore`).
