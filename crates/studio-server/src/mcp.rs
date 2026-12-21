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
the files where you need them. Write the lyrics yourself, with [Verse]/[Chorus]/[Bridge] tags. \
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
    /// Which tracks to copy (e.g. ["drums","bass"]), if the song is split. Omit to copy the full
    /// mix (plus every track when the song is split).
    #[serde(default)]
    pub tracks: Option<Vec<String>>,
    /// Base file name without extension. Defaults to a slug of the title.
    #[serde(default)]
    pub name: Option<String>,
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

    #[tool(description = "Split an existing song into tracks (vocals, drums, bass, guitar, piano, other). Returns a job; poll get_job.")]
    async fn split_tracks(&self, Parameters(a): Parameters<SongArgs>) -> String {
        queued(self.state.submit(JobSpec::Split { song_id: a.song_id }).await)
    }

    #[tool(description = "Status of a job: status (queued/running/done/failed/cancelled), stage, progress 0-1, error, and the song (with file paths) once known.")]
    async fn get_job(&self, Parameters(a): Parameters<IdArgs>) -> String {
        let Some(job) = self.state.job(&a.id).await else { return err("no such job") };
        let kind = match job.spec { JobSpec::Generate(_) => "generate", JobSpec::Import(_) => "import", JobSpec::Split { .. } => "split" };
        let mut out = json!({
            "job_id": job.id, "kind": kind,
            "status": job.status, "stage": job.stage, "progress": job.progress, "error": job.error,
        });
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
            "id": s.id, "title": s.title, "duration_secs": s.duration_secs, "split": s.is_split(),
            "audio": s.audio, "tracks": s.tracks.iter().map(|t| json!({"name": t.name, "path": t.path})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>())
    }

    #[tool(description = "List the music models and which one is the default (first available).")]
    async fn list_models(&self) -> String {
        text(self.state.models())
    }

    #[tool(description = "Copy a song's full mix and/or tracks as WAV files into a folder (e.g. a game's assets/music). Returns the written paths.")]
    async fn export(&self, Parameters(a): Parameters<ExportArgs>) -> String {
        match self.do_export(a).await {
            Ok(paths) => text(json!({"written": paths})),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Free the GPU now (unload the music model). It reloads on the next generation.")]
    async fn unload_models(&self) -> String {
        if self.state.is_busy() {
            return err("a job is running; wait or cancel it first");
        }
        self.state.unload().await;
        text(json!({"state": "unloaded"}))
    }
}

impl StudioMcp {
    async fn do_export(&self, a: ExportArgs) -> anyhow::Result<Vec<PathBuf>> {
        let song = self.state.song(&a.song_id).await.ok_or_else(|| anyhow::anyhow!("no such song {}", a.song_id))?;
        let dest = PathBuf::from(&a.dest_dir);
        std::fs::create_dir_all(&dest)?;
        let mut files: Vec<(PathBuf, String)> = Vec::new();
        if a.tracks.is_none() {
            files.push((song.audio.clone(), if song.is_split() { "-mix".into() } else { String::new() }));
        }
        for t in &song.tracks {
            if a.tracks.as_ref().is_some_and(|w| w.iter().any(|n| n == &t.name)) || a.tracks.is_none() {
                files.push((t.path.clone(), format!("-{}", t.name)));
            }
        }
        if files.is_empty() {
            anyhow::bail!("nothing to export: the song has no such tracks (split it first?)");
        }
        let base = a.name.unwrap_or_else(|| slug(&song.title));
        let mut written = Vec::new();
        for (src, suffix) in files {
            let to = dest.join(format!("{base}{suffix}.wav"));
            std::fs::copy(&src, &to)?;
            written.push(to);
        }
        Ok(written)
    }
}

fn slug(s: &str) -> String {
    let s: String = s.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() { "music".into() } else { s.chars().take(40).collect() }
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
