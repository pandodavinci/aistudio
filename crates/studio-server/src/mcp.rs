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

const INSTRUCTIONS: &str = "Local music studio. Two decoupled steps: \
(1) generate_music makes a song (audio) from a style caption and optional lyrics; \
(2) import_to_tracks separates any audio (a generation, or a local file) into tracks: \
vocals, drums, bass, guitar, piano, other. Both are slow GPU jobs (a 3-minute song takes \
about 3 minutes, plus model loading the first time; separation ~20 s): they return a job_id \
at once; poll get_job every 10-30 s until status is done, then use export to copy the files \
where you need them. Write the lyrics yourself, with [Verse]/[Chorus]/[Bridge] tags. \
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
    /// Also separate the result into tracks when it is ready.
    #[serde(default)]
    pub then_import: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ImportArgs {
    /// Absolute path of a local audio file (FLAC, WAV, MP3, OGG). Give this or generation_id.
    #[serde(default)]
    pub path: Option<String>,
    /// A generation id from generate_music / list_generations.
    #[serde(default)]
    pub generation_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct IdArgs {
    pub id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExportArgs {
    /// A generation id or a project id.
    pub id: String,
    /// Destination folder (absolute path). Created if missing.
    pub dest_dir: String,
    /// For a project: which tracks to copy (e.g. ["drums","bass"]). Omit for all tracks plus the source mix.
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

#[tool_router]
impl StudioMcp {
    fn new(state: Shared) -> Self {
        Self { state, tool_router: Self::tool_router() }
    }

    #[tool(description = "Step 1: queue a song generation. Returns a job; poll get_job with its id.")]
    async fn generate_music(&self, Parameters(a): Parameters<GenerateArgs>) -> String {
        let req = GenerateRequest {
            caption: a.caption,
            lyrics: a.lyrics,
            duration: a.duration,
            bpm: a.bpm,
            keyscale: a.key,
            seed: a.seed,
            model: a.model,
            then_import: a.then_import,
        };
        match self.state.submit(JobSpec::Generate(req)).await {
            Ok(j) => text(json!({"job_id": j.id, "status": j.status})),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Step 2: queue separation of audio into tracks (vocals, drums, bass, guitar, piano, other), from a local file path or a generation_id. Returns a job; poll get_job.")]
    async fn import_to_tracks(&self, Parameters(a): Parameters<ImportArgs>) -> String {
        let source = match (a.path, a.generation_id) {
            (Some(p), None) => ImportSource::Path(PathBuf::from(p)),
            (None, Some(g)) => ImportSource::Generation(g),
            _ => return err("give exactly one of path or generation_id"),
        };
        match self.state.submit(JobSpec::Import(ImportRequest { source })).await {
            Ok(j) => text(json!({"job_id": j.id, "status": j.status})),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Status of a job: status (queued/running/done/failed/cancelled), stage, progress 0-1, error, and when done the result (generation or project) with its file paths.")]
    async fn get_job(&self, Parameters(a): Parameters<IdArgs>) -> String {
        let Some(job) = self.state.job(&a.id).await else { return err("no such job") };
        let mut out = json!({
            "job_id": job.id, "kind": match job.spec { JobSpec::Generate(_) => "generate", JobSpec::Import(_) => "import" },
            "status": job.status, "stage": job.stage, "progress": job.progress, "error": job.error,
        });
        if let Some(id) = &job.result {
            if let Some(g) = self.state.generation(id).await {
                out["generation"] = json!(g);
            } else if let Some(p) = self.state.projects.read().await.iter().find(|p| &p.id == id) {
                out["project"] = json!(p);
            }
        }
        text(out)
    }

    #[tool(description = "List generated songs (step 1 results), newest first.")]
    async fn list_generations(&self) -> String {
        let g = self.state.generations.read().await;
        text(g.iter().map(|g| json!({"id": g.id, "title": g.title, "duration_secs": g.duration_secs, "audio": g.audio, "caption": g.request.caption})).collect::<Vec<_>>())
    }

    #[tool(description = "List track projects (step 2 results), newest first, with their track file paths.")]
    async fn list_projects(&self) -> String {
        text(&*self.state.projects.read().await)
    }

    #[tool(description = "List the music models and which one is the default (first available).")]
    async fn list_models(&self) -> String {
        text(self.state.models())
    }

    #[tool(description = "Copy a generation's audio, or a project's tracks, as WAV files into a folder (e.g. a game's assets/music). Returns the written paths.")]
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
        let dest = PathBuf::from(&a.dest_dir);
        std::fs::create_dir_all(&dest)?;
        let mut files: Vec<(PathBuf, String)> = Vec::new();
        let title;
        if let Some(g) = self.state.generation(&a.id).await {
            title = g.title.clone();
            files.push((g.audio.clone(), String::new()));
        } else {
            let projects = self.state.projects.read().await;
            let p = projects.iter().find(|p| p.id == a.id).ok_or_else(|| anyhow::anyhow!("no generation or project {}", a.id))?;
            title = p.title.clone();
            if a.tracks.is_none() {
                files.push((p.source.clone(), "-mix".into()));
            }
            for t in &p.tracks {
                if a.tracks.as_ref().is_none_or(|w| w.iter().any(|n| n == &t.name)) {
                    files.push((t.path.clone(), format!("-{}", t.name)));
                }
            }
        }
        let base = a.name.unwrap_or_else(|| slug(&title));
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
