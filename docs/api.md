# studiod HTTP API (prototype)

Base: `http://127.0.0.1:7777`. JSON bodies use the types in `crates/studio-core/src/lib.rs`.
Everything is local, so clients read audio files **directly from the paths** in
`Song.audio` and `Track.path` (no file streaming endpoint).

Model: a **Song** is one piece of audio (generated or imported). Its `tracks` are empty until it
is split. Two decoupled operations make songs (generate, import); one adds tracks (split).

| Method | Path | Body → Response |
|---|---|---|
| GET | `/api/health` | → `{"ok": true, "soundfont": bool}` (can play General MIDI programs) |
| GET | `/api/songs` | → `[Song]` newest first |
| GET | `/api/songs/{id}` | → `Song` |
| PATCH | `/api/songs/{id}` | `SongEdit` `{"title"?, "sections"?, "game"?, "automation"?: [{"track", "param", "points": [[beat, value]]}], "beats"?: {"bpm", "first", "per_bar"}, "mix"?: {"drums": {"volume": 0-1.5, "pan": -1..1, "mute", "solo", "fx"?: `Fx`}}}` → `Song`. A given track's mix is replaced whole |
| DELETE | `/api/songs/{id}` | → `{"deleted": id}`. Files too, for good. 409 while a split, retake or transcription of it is queued or running |
| POST | `/api/generate` | `GenerateRequest` → `Job` (queued). `then_split: true` chains a split |
| POST | `/api/import` | `{"path": "/abs/file.flac", "split": true}` → `Job` (queued) |
| POST | `/api/songs/{id}/split` | → `Job` (queued). 404 if there is no such song; 409 if it is already split, or a split is queued/running |
| POST | `/api/songs/{id}/export` | `ExportRequest` `{"dest_dir", "format": "flac"\|"mp3"\|"ogg"\|"wav", "mix": true, "original": false, "range": [from, to]?, "daw": false, "tracks": [..]\|null, "name"?}` → `{"written": [paths]}`. The full mix is the one set in the mixer, or `Song.audio` with `original`. Runs at once (CPU, not queued), a few seconds |
| POST | `/api/songs/{id}/retake` | `{"from_secs", "seed"?}` → `Job`: a new song, the same up to there. Needs `Song.can_retake` |
| POST | `/api/songs/{id}/transcribe` | `{"track": "bass"}` → `Job`: adds a muted MIDI track with that stem's notes |
| POST | `/api/songs/{id}/midi` | `MidiEdit` (name + notes) → `Song`. Notes are in beats of `Song.beats` (else 120 BPM), 0 = first bar line |
| PATCH / DELETE | `/api/songs/{id}/midi/{track}` | by id or name. `MidiEdit`: name, drums, `synth` (a `Patch`) or `kit` (a `DrumKit`), or `program` (SoundFont), notes (all, or a `range` of beats), transpose → `Song` |
| GET | `/api/songs/{id}/describe` | → the song bar by bar: chords, energy per track. `?track=bass` (or `mix`) → how that sounds, measured |
| GET / PUT | `/api/view` | what the app shows (`View`, null when no app is open). The app writes it |
| POST | `/api/agent/undo`, `/api/agent/redo` | → `AgentChange`: the agent's last change, taken back or made again |
| POST | `/api/songs/{id}/arrange` | `{"parts": [{"name", "bar", "bars"}], "title"?}` (bars from 0) → the new `Song` |
| POST | `/api/songs/{id}/game` | `{"dest_dir", "range": [from, to], "format"?: "ogg"\|"wav"\|"flac", "name"?}` → `{"written", "notes"?}`: one loop per layer |
| GET / POST | `/api/samples` | names / `NewSample`: `{"name", "path"}` or `{"name", "song_id", "track", "range"}` → `{"name"}` |
| GET | `/api/jobs` | → `[Job]` newest first |
| GET | `/api/jobs/{id}` | → `Job` |
| POST | `/api/jobs/{id}/cancel` | → `Job`. Any kind of job. Returns at once; a running job becomes `cancelled` when it has stopped (seconds). 404 if there is no such job |
| GET | `/api/music-models` | → `[ModelInfo]` (picker; first available = default). `GenerateRequest.model` picks one |
| GET | `/api/models` | → `{"state": "unloaded"\|"loading"\|"ready"}` (the music model) |
| POST | `/api/models/unload` | → `{"state": "unloaded"}`. 409 while a job is running |
| GET (WebSocket) | `/api/events` | server → client text frames, each one `Event` as JSON: `job`, `song` (added or changed, full song), `song_deleted`, `samples`, `app` (an `AppCommand` for the app to follow), `agent` (an `AgentChange` to show), `models` |
| POST | `/mcp` | MCP streamable HTTP |

`Job.song_id`: set from the start for a split job (so a client can show "Splitting… 42%" on that
song), and when done for generate/import jobs.
`Job.split_job_id`: on a generate job with `then_split`, the split job it queued (set before `done`).
