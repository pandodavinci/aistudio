//! Shared types between studiod, the GUI, the CLI and MCP. Serde only, no I/O except `paths`.
//!
//! The model: a **Song** is one piece of audio (generated, or imported from a file). Its
//! **tracks** (stems) are an optional layer: empty until the song is split.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub mod paths;

pub const SAMPLE_RATE: u32 = 48_000;
/// Loops blend their last moments into what precedes their start, in the player and in exports.
pub const LOOP_FADE_SECS: f64 = 0.01;
pub const DEFAULT_PORT: u16 = 7777;
/// The tracks `htdemucs_6s` produces, in display order.
pub const STEMS: [&str; 6] = ["vocals", "drums", "bass", "guitar", "piano", "other"];

/// Make a new song from a prompt.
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
    /// Split the new song into tracks when it is ready.
    #[serde(default, alias = "then_import")]
    pub then_split: bool,
}

/// Add a song from a local audio file (FLAC, WAV, MP3, OGG, M4A).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportRequest {
    pub path: PathBuf,
    /// Split it into tracks right away (default true).
    #[serde(default = "yes")]
    pub split: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobSpec {
    Generate(GenerateRequest),
    Import(ImportRequest),
    /// A new song: `song_id` up to `from_secs`, newly generated after.
    Retake { song_id: String, from_secs: f64, #[serde(default)] seed: Option<i64> },
    /// Separate an existing song into tracks.
    Split { song_id: String },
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
    /// Human-readable stage, e.g. "loading model", "plan", "music", "separating".
    pub stage: String,
    /// 0.0..=1.0 when known.
    pub progress: Option<f32>,
    pub error: Option<String>,
    /// The song this job is about: known from the start for `Split`, set when done otherwise.
    pub song_id: Option<String>,
    /// For a `Generate` job with `then_split`: the split job it queued, set before it is `Done`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_job_id: Option<String>,
    pub created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetakeOf {
    pub song_id: String,
    /// The same as that song up to here.
    pub from_secs: f64,
}

/// Body of `POST /api/songs/{id}/retake`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetakeRequest {
    pub from_secs: f64,
    #[serde(default)]
    pub seed: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SongSource {
    Generated {
        request: GenerateRequest,
        /// Id of the music model that made it.
        model: String,
        seed: Option<i64>,
        /// What the model planned: bpm, keyscale, caption it wrote, … (raw).
        #[serde(default)]
        plan: serde_json::Value,
        /// Another take of an earlier song.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retake_of: Option<RetakeOf>,
    },
    Imported {
        /// Original file name.
        file_name: String,
    },
}

/// The song's beat grid, measured from its audio: a constant tempo.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Beats {
    pub bpm: f64,
    /// Seconds of the first bar line (0 or later, less than a bar).
    pub first: f64,
    pub per_bar: u32,
}

impl Beats {
    /// Time in seconds -> beats since the first bar line, and back.
    pub fn at(&self, secs: f64) -> f64 {
        (secs - self.first) * self.bpm / 60.0
    }
    pub fn secs(&self, beat: f64) -> f64 {
        self.first + beat * 60.0 / self.bpm
    }
}

/// How one track sounds in the song's mix.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackMix {
    /// 0.0 to `MAX_VOLUME`; 1.0 = as separated.
    pub volume: f32,
    /// -1.0 (left) to 1.0 (right). Turns the other side down; the centre changes nothing.
    pub pan: f32,
    pub mute: bool,
    /// When any track is solo, only solo tracks are heard.
    pub solo: bool,
}

impl TrackMix {
    pub const MAX_VOLUME: f32 = 1.5;

    pub fn clamped(self) -> Self {
        Self { volume: self.volume.clamp(0.0, Self::MAX_VOLUME), pan: self.pan.clamp(-1.0, 1.0), ..self }
    }
}

impl Default for TrackMix {
    fn default() -> Self {
        Self { volume: 1.0, pan: 0.0, mute: false, solo: false }
    }
}

/// The [left, right] gain of each track. Playback and export both use this, so they sound the same.
pub fn mix_gains(mix: &[TrackMix]) -> Vec<[f32; 2]> {
    let any_solo = mix.iter().any(|m| m.solo);
    mix.iter()
        .map(|m| {
            let volume = if if any_solo { m.solo } else { !m.mute } { m.volume } else { 0.0 };
            [volume * (1.0 - m.pan).min(1.0), volume * (1.0 + m.pan).min(1.0)]
        })
        .collect()
}

/// Change a song (`PATCH /api/songs/{id}`). Absent fields stay as they are.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SongEdit {
    #[serde(default)]
    pub title: Option<String>,
    /// By track name.
    #[serde(default)]
    pub mix: Option<std::collections::BTreeMap<String, TrackMix>>,
    /// Correct the measured beat grid.
    #[serde(default)]
    pub beats: Option<Beats>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    /// One of `STEMS`.
    pub name: String,
    pub path: PathBuf,
    /// Peak level, to hide silent stems (e.g. vocals of an instrumental).
    pub peak: f32,
    #[serde(default)]
    pub mix: TrackMix,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub source: SongSource,
    /// The full mix: 48 kHz stereo 16-bit WAV.
    pub audio: PathBuf,
    pub duration_secs: f64,
    /// Empty until split. Same length and rate as `audio`.
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// None if it has no steady beat, or was not measured yet.
    #[serde(default)]
    pub beats: Option<Beats>,
    #[serde(default)]
    pub beats_measured: bool,
    /// The model can continue it from any point (set by the server).
    #[serde(default)]
    pub can_retake: bool,
    pub created_at: u64,
}

impl Song {
    pub fn is_split(&self) -> bool {
        !self.tracks.is_empty()
    }

    /// The user changed the mix, so it differs from `audio`.
    pub fn is_mixed(&self) -> bool {
        self.tracks.iter().any(|t| t.mix != TrackMix::default())
    }
}

/// Audio file format for export. Adding one = a variant here + an encoder in
/// `studio_engine::encode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Wav,
    #[default]
    Flac,
    Mp3,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 3] = [ExportFormat::Flac, ExportFormat::Mp3, ExportFormat::Wav];

    pub fn ext(self) -> &'static str {
        match self {
            ExportFormat::Wav => "wav",
            ExportFormat::Flac => "flac",
            ExportFormat::Mp3 => "mp3",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Wav => "WAV (16-bit)",
            ExportFormat::Flac => "FLAC (lossless)",
            ExportFormat::Mp3 => "MP3 (320 kbps)",
        }
    }
}

/// Write a song's full mix and/or tracks as audio files into a folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportRequest {
    /// Destination folder (absolute). Created if missing.
    pub dest_dir: PathBuf,
    #[serde(default)]
    pub format: ExportFormat,
    /// Include the full mix (default true): as set in the mixer, if the song is split.
    #[serde(default = "yes")]
    pub mix: bool,
    /// Make the full mix the untouched `Song.audio` instead.
    #[serde(default)]
    pub original: bool,
    /// Tracks to include by name. None = every track (if the song is split); empty = none.
    #[serde(default)]
    pub tracks: Option<Vec<String>>,
    /// Only this part, [start, end] in seconds, made to loop without a click.
    #[serde(default)]
    pub range: Option<[f64; 2]>,
    /// Base file name without extension. None = a slug of the song title.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportResult {
    pub written: Vec<PathBuf>,
}

/// `"Dark synthwave, 100 bpm!"` → `"dark-synthwave-100-bpm"` (file-name safe, max 40 chars).
pub fn slug(s: &str) -> String {
    let s: String = s.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() { "music".into() } else { s.chars().take(40).collect::<String>().trim_end_matches('-').to_string() }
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
    /// Why it is not available, and what to do about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// State of the *music* model in GPU memory (the splitter is a short-lived process).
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
    /// A song was added, or changed (e.g. its tracks appeared). Always the full song.
    Song(Song),
    SongDeleted { id: String },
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
