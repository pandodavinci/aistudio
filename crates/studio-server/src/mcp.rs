//! MCP endpoint at /mcp (streamable HTTP). Same operations as the REST API.

use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use studio_core::*;

use crate::state::Shared;

const INSTRUCTIONS: &str = "Local music studio. Everything is a song: generate_music makes one \
from a style caption and optional lyrics; import_audio adds one from a local audio file. A song can \
then be split into tracks (vocals, drums, bass, guitar, piano, other) with split_tracks, or in one go \
with then_split / split. These are slow GPU jobs (a 3-minute song takes about 3 minutes, plus ~1.5 min \
of model loading the first time; a split ~20-40 s): they return a job_id at once; poll get_job every \
10-30 s until status is done (it then includes the song with its file paths), and use export to copy \
the files where you need them. With then_split, the done generate job has a split_job_id: poll that one \
for the tracks. Write the lyrics yourself, with [Verse]/[Chorus]/[Bridge] tags. \
Leave lyrics empty for an instrumental.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GenerateArgs {
    /// Style description: genre, mood, instruments, tempo feel, vocal type. e.g. "dark synthwave, female vocals, 100 bpm".
    pub caption: String,
    /// Lyrics with section tags like [Verse 1], [Chorus]. Omit or empty = instrumental.
    #[serde(default)]
    pub lyrics: Option<String>,
    /// Length in seconds (10-600). Omit to let the model decide.
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub bpm: Option<f64>,
    /// Musical key, e.g. "A minor".
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub seed: Option<i64>,
    /// Music model id from list_models. Omit for the default.
    #[serde(default)]
    pub model: Option<String>,
    /// Also split the song into tracks when it is ready.
    #[serde(default)]
    pub then_split: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ImportArgs {
    /// Absolute path of a local audio file (FLAC, WAV, MP3, OGG, M4A).
    pub path: String,
    /// Split it into tracks right away. Default true.
    #[serde(default)]
    pub split: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct IdArgs {
    pub id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SongArgs {
    pub song_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExportArgs {
    pub song_id: String,
    /// Destination folder (absolute path). Created if missing.
    pub dest_dir: String,
    /// "flac" (default, lossless), "mp3" (320 kbps) or "wav" (16-bit).
    #[serde(default)]
    pub format: Option<String>,
    /// Which tracks to write (e.g. ["drums","bass"]), if the song is split. Omit for every track.
    #[serde(default)]
    pub tracks: Option<Vec<String>>,
    /// Include the full mix. Default: true when `tracks` is omitted, false when it is given.
    #[serde(default)]
    pub mix: Option<bool>,
    /// Export only from here (seconds)... For a game: a section that repeats without a click.
    #[serde(default)]
    pub loop_start: Option<f64>,
    /// ...to here. For a musical loop use bar lines: beats.first + n * beats.per_bar * 60 / beats.bpm (see list_songs).
    #[serde(default)]
    pub loop_end: Option<f64>,
    /// Export the untouched original instead of the mix set with set_mix. Default false.
    #[serde(default)]
    pub original: bool,
    /// Base file name without extension. Defaults to a slug of the title.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MixArgs {
    pub song_id: String,
    /// Track name, e.g. "vocals", "drums", "bass".
    pub track: String,
    /// 0.0 (silent) to 1.5; 1.0 = unchanged.
    #[serde(default)]
    pub volume: Option<f32>,
    /// -1.0 (left) to 1.0 (right); 0 = centre.
    #[serde(default)]
    pub pan: Option<f32>,
    #[serde(default)]
    pub mute: Option<bool>,
    /// While any track is solo, only solo tracks are heard.
    #[serde(default)]
    pub solo: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RetakeArgs {
    pub song_id: String,
    /// Keep the song up to this point (seconds); everything after is generated again.
    pub from_secs: f64,
    #[serde(default)]
    pub seed: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RenameArgs {
    pub song_id: String,
    pub title: String,
}

#[derive(Clone)]
pub struct StudioMcp {
    state: Shared,
    tool_router: ToolRouter<Self>,
}

fn text(v: impl serde::Serialize) -> String {
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

fn err(e: impl std::fmt::Display) -> String {
    text(json!({"error": e.to_string()}))
}

fn queued(r: anyhow::Result<Job>) -> String {
    match r {
        Ok(j) => text(json!({"job_id": j.id, "status": j.status, "song_id": j.song_id})),
        Err(e) => err(format!("{e:#}")),
    }
}

#[tool_router]
impl StudioMcp {
    fn new(state: Shared) -> Self {
        Self { state, tool_router: Self::tool_router() }
    }

    #[tool(description = "Queue a new song generation. Returns a job; poll get_job with its id.")]
    async fn generate_music(&self, Parameters(a): Parameters<GenerateArgs>) -> String {
        let req = GenerateRequest {
            caption: a.caption,
            lyrics: a.lyrics,
            duration: a.duration,
            bpm: a.bpm,
            keyscale: a.key,
            seed: a.seed,
            model: a.model,
            then_split: a.then_split,
        };
        queued(self.state.submit(JobSpec::Generate(req)).await)
    }

    #[tool(description = "Add a song from a local audio file, split into tracks by default. Returns a job; poll get_job.")]
    async fn import_audio(&self, Parameters(a): Parameters<ImportArgs>) -> String {
        let req = ImportRequest { path: PathBuf::from(a.path), split: a.split.unwrap_or(true) };
        queued(self.state.submit(JobSpec::Import(req)).await)
    }

    #[tool(description = "Make another take of a generated song: identical up to from_secs, newly composed from there to the end. Adds a new song and keeps the old one. Needs can_retake (see list_songs). Returns a job; poll get_job.")]
    async fn retake_song(&self, Parameters(a): Parameters<RetakeArgs>) -> String {
        queued(self.state.submit(JobSpec::Retake { song_id: a.song_id, from_secs: a.from_secs, seed: a.seed }).await)
    }

    #[tool(description = "Split an existing song into tracks (vocals, drums, bass, guitar, piano, other). Returns a job; poll get_job.")]
    async fn split_tracks(&self, Parameters(a): Parameters<SongArgs>) -> String {
        queued(self.state.submit(JobSpec::Split { song_id: a.song_id }).await)
    }

    #[tool(description = "Status of a job: status (queued/running/done/failed/cancelled), stage, progress 0-1, error, split_job_id (after generate_music with then_split), and the song (with file paths) once known.")]
    async fn get_job(&self, Parameters(a): Parameters<IdArgs>) -> String {
        let Some(job) = self.state.job(&a.id) else { return err("no such job") };
        let kind = match job.spec { JobSpec::Generate(_) => "generate", JobSpec::Import(_) => "import", JobSpec::Retake { .. } => "retake", JobSpec::Split { .. } => "split" };
        let mut out = json!({
            "job_id": job.id, "kind": kind,
            "status": job.status, "stage": job.stage, "progress": job.progress, "error": job.error,
        });
        if let Some(split) = &job.split_job_id {
            out["split_job_id"] = json!(split);
        }
        if let Some(id) = &job.song_id
            && let Some(song) = self.state.song(id).await
        {
            out["song"] = json!(song);
        }
        text(out)
    }

    #[tool(description = "List songs, newest first: id, title, duration, whether it is split, audio and track paths.")]
    async fn list_songs(&self) -> String {
        let songs = self.state.songs.read().await;
        text(songs.iter().map(|s| json!({
            "id": s.id, "title": s.title, "duration_secs": s.duration_secs, "split": s.is_split(), "can_retake": s.can_retake, "beats": s.beats,
            "audio": s.audio, "tracks": s.tracks.iter().map(|t| json!({"name": t.name, "path": t.path, "mix": t.mix})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>())
    }

    #[tool(description = "List the music models and which one is the default (first available).")]
    async fn list_models(&self) -> String {
        text(self.state.models())
    }

    #[tool(description = "Write a song's full mix and/or tracks as FLAC, MP3 or WAV files into a folder (e.g. a game's assets/music). Takes a few seconds. Returns the written paths.")]
    async fn export(&self, Parameters(a): Parameters<ExportArgs>) -> String {
        let format = match a.format.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None | Some("flac") => ExportFormat::Flac,
            Some("mp3") => ExportFormat::Mp3,
            Some("wav") => ExportFormat::Wav,
            Some(f) => return err(format!("unknown format {f:?}: use flac, mp3 or wav")),
        };
        let range = match (a.loop_start, a.loop_end) {
            (None, None) => None,
            (start, Some(end)) => Some([start.unwrap_or(0.0), end]),
            _ => return err("loop_start needs a loop_end"),
        };
        let req = ExportRequest {
            range,
            dest_dir: PathBuf::from(a.dest_dir),
            format,
            mix: a.mix.unwrap_or(a.tracks.is_none()),
            original: a.original,
            tracks: a.tracks,
            name: a.name,
        };
        match self.state.export(&a.song_id, req).await {
            Ok(r) => text(r),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Set how one track of a split song sounds in its mix: volume, pan, mute, solo. Only the given fields change. The user sees and hears it live; export writes this mix. Returns every track's mix.")]
    async fn set_mix(&self, Parameters(a): Parameters<MixArgs>) -> String {
        let change = |m: &mut TrackMix| {
            m.volume = a.volume.unwrap_or(m.volume);
            m.pan = a.pan.unwrap_or(m.pan);
            m.mute = a.mute.unwrap_or(m.mute);
            m.solo = a.solo.unwrap_or(m.solo);
        };
        match self.state.edit_track_mix(&a.song_id, &a.track, change).await {
            Ok(s) => text(s.tracks.iter().map(|t| json!({"name": t.name, "mix": t.mix})).collect::<Vec<_>>()),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Rename a song.")]
    async fn rename_song(&self, Parameters(a): Parameters<RenameArgs>) -> String {
        match self.state.edit_song(&a.song_id, SongEdit { title: Some(a.title), ..Default::default() }).await {
            Ok(s) => text(json!({"song_id": s.id, "title": s.title})),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Cancel a queued or running job. It stops within seconds; get_job then says cancelled.")]
    async fn cancel_job(&self, Parameters(a): Parameters<IdArgs>) -> String {
        match self.state.cancel(&a.id) {
            Ok(j) => text(json!({"job_id": j.id, "status": j.status})),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Free the GPU now (unload the music model). It reloads on the next generation.")]
    async fn unload_models(&self) -> String {
        match self.state.unload().await {
            Ok(()) => text(json!({"state": "unloaded"})),
            Err(e) => err(e),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for StudioMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("studio", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

pub fn routes(state: Shared) -> axum::Router<Shared> {
    let service: StreamableHttpService<StudioMcp, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(StudioMcp::new(state.clone())),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    axum::Router::new().route_service("/mcp", service)
}
