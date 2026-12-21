# Studio (working name)

A local music-generation studio for **ACE Music V1 Flash**: a Rust server that owns the GPU,
a [Rune](https://github.com/anomalyco/rune) desktop GUI (Linux + Windows) showing each song as separate
tracks, and an MCP endpoint so other agents/projects can generate music.

Status: **planning done, M1 prototype next**. Nothing is built yet.

- [docs/FINDINGS.md](docs/FINDINGS.md): what the model can and can't do, and the GPU leak in the official app
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): server / engine / GUI / MCP design
- [docs/ROADMAP.md](docs/ROADMAP.md): phased plan

## Free the GPU if the official app left the model loaded

```bash
nvidia-smi --query-compute-apps=pid,process_name,used_memory --format=csv
pkill -f acemusic; pkill -9 -f VLLM::EngineCore
```
