# studiod HTTP API (prototype)

Base: `http://127.0.0.1:7777`. JSON bodies use the types in `crates/studio-core/src/lib.rs`.
Everything is local, so clients read audio files **directly from the paths** in
`Song.audio` and `Track.path` (no file streaming endpoint).

Model: a **Song** is one piece of audio (generated or imported). Its `tracks` are empty until it
is split. Two decoupled operations make songs (generate, import); one adds tracks (split).

| Method | Path | Body → Response |
|---|---|---|
| GET | `/api/health` | → `{"ok":true}` |
| GET | `/api/songs` | → `[Song]` newest first |
| GET | `/api/songs/{id}` | → `Song` |
| POST | `/api/generate` | `GenerateRequest` → `Job` (queued). `then_split: true` chains a split |
| POST | `/api/import` | `{"path": "/abs/file.flac", "split": true}` → `Job` (queued) |
| POST | `/api/songs/{id}/split` | → `Job` (queued). 404 if there is no such song; 409 if it is already split, or a split is queued/running |
| POST | `/api/songs/{id}/export` | `ExportRequest` `{"dest_dir", "format": "flac"\|"mp3"\|"wav", "mix": true, "tracks": [..]\|null, "name"?}` → `{"written": [paths]}`. Runs at once (CPU, not queued), a few seconds |
| GET | `/api/jobs` | → `[Job]` newest first |
| GET | `/api/jobs/{id}` | → `Job` |
| POST | `/api/jobs/{id}/cancel` | → `Job`. Any kind of job. Returns at once; a running job becomes `cancelled` when it has stopped (seconds). 404 if there is no such job |
| GET | `/api/music-models` | → `[ModelInfo]` (picker; first available = default). `GenerateRequest.model` picks one |
| GET | `/api/models` | → `{"state": "unloaded"\|"loading"\|"ready"}` (the music model) |
| POST | `/api/models/unload` | → `{"state": "unloaded"}`. 409 while a job is running |
| GET (WebSocket) | `/api/events` | server → client text frames, each one `Event` as JSON: `job`, `song` (added or changed, full song), `models` |
| POST | `/mcp` | MCP streamable HTTP |

`Job.song_id`: set from the start for a split job (so a client can show "Splitting… 42%" on that
song), and when done for generate/import jobs.
`Job.split_job_id`: on a generate job with `then_split`, the split job it queued (set before `done`).
