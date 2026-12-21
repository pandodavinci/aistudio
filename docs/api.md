# studiod HTTP API (prototype)

Base: `http://127.0.0.1:7777`. JSON bodies use the types in `crates/studio-core/src/lib.rs`.
Everything is local, so clients read audio files **directly from the paths** in
`Generation.audio`, `Project.source` and `Track.path` (no file streaming endpoint).

| Method | Path | Body → Response |
|---|---|---|
| GET | `/api/health` | → `{"ok":true}` |
| GET | `/api/generations` | → `[Generation]` newest first |
| GET | `/api/projects` | → `[Project]` newest first |
| GET | `/api/jobs` | → `[Job]` newest first |
| GET | `/api/jobs/{id}` | → `Job` |
| POST | `/api/generate` | `GenerateRequest` → `Job` (queued) |
| POST | `/api/import` | `ImportRequest` → `Job` (queued) |
| POST | `/api/jobs/{id}/cancel` | → `Job` |
| GET | `/api/music-models` | → `[ModelInfo]` (picker; first available = default). `GenerateRequest.model` picks one |
| GET | `/api/models` | → `{"state": ModelState}` |
| POST | `/api/models/unload` | → `{"state": "unloaded"}` |
| GET (WebSocket) | `/api/events` | server → client text frames, each one `Event` as JSON |
| POST | `/mcp` | MCP streamable HTTP |

`ImportRequest` JSON examples:
`{"source":{"path":"/home/me/Music/song.flac"}}` or `{"source":{"generation":"a1b2c3d4e5f6"}}`.
