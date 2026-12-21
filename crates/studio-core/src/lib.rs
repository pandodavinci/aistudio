//! Shared types between studiod, the GUI, the CLI and MCP. Serde only, no I/O except `paths`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub mod paths;

pub const SAMPLE_RATE: u32 = 48_000;
pub const DEFAULT_PORT: u16 = 7777;
/// The tracks `htdemucs_6s` produces, in display order.
pub const STEMS: [&str; 6] = ["vocals", "drums", "bass", "guitar", "piano", "other"];

/// Step 1: make audio from a prompt.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GenerateRequest {
    /// Style / description of the music (required).
    pub caption: String,
    /// Lyrics with [Verse]/[Chorus] tags. Empty or None = instrumental.
    #[serde(default)]
    pub lyrics: Option<String>,
    /// Seconds. None = the model decides.
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub bpm: Option<f64>,
    /// e.g. "A minor", "F# major".
    #[serde(default)]
    pub keyscale: Option<String>,
    #[serde(default)]
    pub seed: Option<i64>,
    /// Music model id (see `GET /api/music-models`). None = the default model.
    #[serde(default)]
    pub model: Option<String>,
    /// Chain step 2 when the audio is ready.
    #[serde(default)]
    pub then_import: bool,
}

/// Step 2: separate any audio into tracks.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportSource {
    /// A local audio file (FLAC, WAV, MP3, OGG, …).
    Path(PathBuf),
    /// A generation from step 1.
    Generation(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportRequest {
    pub source: ImportSource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobSpec {
    Generate(GenerateRequest),
    Import(ImportRequest),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub spec: JobSpec,
    pub status: JobStatus,
    /// Human-readable stage, e.g. "loading models", "plan", "music tokens", "separating".
    pub stage: String,
    /// 0.0..=1.0 when known.
    pub progress: Option<f32>,
    pub error: Option<String>,
    /// Set when done: the generation or project id this job produced.
    pub result: Option<String>,
    pub created_at: u64,
}

/// Output of step 1.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Generation {
    pub id: String,
    pub title: String,
    pub request: GenerateRequest,
    pub seed: Option<i64>,
    /// Id of the music model that made it.
    #[serde(default)]
    pub model: String,
    /// What the model planned: bpm, key, caption it wrote, … (raw).
    #[serde(default)]
    pub plan: serde_json::Value,
    pub duration_secs: f64,
    pub audio: PathBuf,
    pub created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    /// One of `STEMS`.
    pub name: String,
    pub path: PathBuf,
    /// Peak level, to hide silent stems (e.g. vocals of an instrumental).
    pub peak: f32,
}

/// Output of step 2.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub title: String,
    /// Where the audio came from: a file name or "generation:<id>".
    pub origin: String,
    /// 48 kHz stereo copy of the input.
    pub source: PathBuf,
    pub tracks: Vec<Track>,
    pub duration_secs: f64,
    pub created_at: u64,
}

/// A music model the server can run. The first available one is the default.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    /// Weights and runtime present on this machine.
    pub available: bool,
    /// Currently in GPU memory.
    pub loaded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelState {
    Unloaded,
    Loading,
    Ready,
}

/// Broadcast on `WS /events`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Job(Job),
    GenerationAdded(Generation),
    ProjectAdded(Project),
    Models { state: ModelState },
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}
