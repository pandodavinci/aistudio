//! Shared types between studiod, the GUI, the CLI and MCP. Serde only, no I/O except `paths`.
//!
//! The model: a **Song** is one piece of audio (generated, or imported from a file). Its
//! **tracks** (stems) are an optional layer: empty until the song is split.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub mod beat;
pub mod paths;
pub mod sound;
pub use sound::{DrumKit, DrumPiece, Fx, Patch, Wave};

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
    /// Write down the notes of one stem as a new MIDI track.
    Transcribe { song_id: String, track: String },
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

impl Job {
    /// Queued or running.
    pub fn is_pending(&self) -> bool {
        matches!(self.status, JobStatus::Queued | JobStatus::Running)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetakeOf {
    pub song_id: String,
    /// The same as that song up to here.
    pub from_secs: f64,
}

/// A part of a song with a name. Sections follow each other without gaps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub name: String,
    /// First bar, counted from 0 (the bar of beat 0).
    pub bar: i64,
    pub bars: i64,
}

impl Section {
    /// "Verse 2" -> "Verse".
    pub fn kind(&self) -> &str {
        match self.name.rsplit_once(' ') {
            Some((name, n)) if n.parse::<u32>().is_ok() => name,
            _ => &self.name,
        }
    }

    /// "Verse", "Chorus", "Verse" -> "Verse 1", "Chorus", "Verse 2": names that come more than once.
    pub fn number(sections: &mut [Section]) {
        let names: Vec<String> = sections.iter().map(|s| s.kind().to_string()).collect();
        for i in 0..names.len() {
            sections[i].name = names[i].clone();
            if names.iter().filter(|n| **n == names[i]).count() > 1 {
                sections[i].name = format!("{} {}", names[i], names[..=i].iter().filter(|n| **n == names[i]).count());
            }
        }
    }
}

/// A song as layers for a game: each level of intensity adds tracks to the ones before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameMix {
    /// From calm to intense.
    pub names: Vec<String>,
    /// Track → the level it comes in at (1 = the first), or 0 = not in the game.
    pub levels: std::collections::BTreeMap<String, u8>,
}

/// `POST /api/songs/{id}/game`: one looping file per level, all the same length.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameExport {
    pub dest_dir: PathBuf,
    /// The part that loops, in seconds.
    pub range: [f64; 2],
    #[serde(default = "ogg")]
    pub format: ExportFormat,
    #[serde(default)]
    pub name: Option<String>,
}

fn ogg() -> ExportFormat {
    ExportFormat::Ogg
}

/// A new sample for the drum machine (`POST /api/samples`): a file, or a part of a song's track.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NewSample {
    pub name: String,
    pub path: Option<PathBuf>,
    pub song_id: Option<String>,
    /// A stem or MIDI track; None = the whole song.
    pub track: Option<String>,
    /// Seconds, at most 10 apart.
    pub range: Option<[f64; 2]>,
}

/// Bars to take, for a new arrangement (`POST /api/songs/{id}/arrange`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArrangeRequest {
    /// In the new order; a part may come more than once.
    pub parts: Vec<Section>,
    #[serde(default)]
    pub title: Option<String>,
}

/// Body of `POST /api/songs/{id}/transcribe`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscribeRequest {
    /// A stem.
    pub track: String,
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
    /// Effects, before volume and pan.
    #[serde(skip_serializing_if = "is_default")]
    pub fx: Fx,
}

fn is_default(fx: &Fx) -> bool {
    *fx == Fx::default()
}

impl TrackMix {
    pub const MAX_VOLUME: f32 = 1.5;

    pub fn clamped(self) -> Self {
        Self { volume: self.volume.clamp(0.0, Self::MAX_VOLUME), pan: self.pan.clamp(-1.0, 1.0), fx: self.fx.clamped(), ..self }
    }
}

impl Default for TrackMix {
    fn default() -> Self {
        Self { volume: 1.0, pan: 0.0, mute: false, solo: false, fx: Fx::default() }
    }
}

impl TrackMix {
    /// [left, right], leaving mute and solo aside.
    pub fn gains(&self) -> [f32; 2] {
        [self.volume * (1.0 - self.pan).min(1.0), self.volume * (1.0 + self.pan).min(1.0)]
    }
}

/// Which tracks are heard: not muted, and solo if any is.
pub fn heard(mix: &[TrackMix]) -> Vec<bool> {
    let any_solo = mix.iter().any(|m| m.solo);
    mix.iter().map(|m| if any_solo { m.solo } else { !m.mute }).collect()
}

/// One setting of a track that changes over the song: straight lines between points. It takes the
/// place of the fixed value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Automation {
    /// Track name, or `MASTER`.
    pub track: String,
    /// "volume", "pan" or the key of an effect (`Fx::PARAMS`).
    pub param: String,
    /// (beat, value), in order. Empty: none.
    pub points: Vec<(f64, f32)>,
}

impl Automation {
    /// (min, max, moves by ratio) of what can be automated.
    pub fn limits(param: &str) -> Option<(f32, f32, bool)> {
        match param {
            "volume" => Some((0.0, TrackMix::MAX_VOLUME, false)),
            "pan" => Some((-1.0, 1.0, false)),
            key => Fx::PARAMS.iter().find(|p| p.key == key).map(|p| (p.min, p.max, p.log)),
        }
    }
}

/// The [left, right] gain of each track. Playback and export both use this, so they sound the same.
pub fn mix_gains(mix: &[TrackMix]) -> Vec<[f32; 2]> {
    mix.iter().zip(heard(mix)).map(|(m, heard)| if heard { m.gains() } else { [0.0; 2] }).collect()
}

/// One note, in beats of the song's grid (`Song::grid`): 0 is the first bar line, before it is negative.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub start: f64,
    pub duration: f64,
    /// 60 = middle C.
    pub pitch: u8,
    /// 1-127.
    pub velocity: u8,
}

/// Notes played by the built-in synth. The server renders them to `path`, so everything else
/// (player, mixer, export) treats them like any other track.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MidiTrack {
    pub id: String,
    /// Unique within the song, stems included.
    pub name: String,
    /// General MIDI program, 0-127. Ignored for drums.
    pub program: u8,
    /// Pitches are drums of the General MIDI kit (36 kick, 38 snare, 42 hat…).
    #[serde(default)]
    pub drums: bool,
    /// The built-in synth's sound. None: `program` from a SoundFont, or the nearest built-in
    /// sound on a machine without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synth: Option<Patch>,
    /// The same for drums: the drum machine's sound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<DrumKit>,
    pub notes: Vec<Note>,
    /// The rendered WAV, as long as the song. A new file after every change.
    pub path: PathBuf,
    #[serde(default)]
    pub mix: TrackMix,
}

/// Body of `POST /api/songs/{id}/midi` (name, program and notes; the rest is optional) and of
/// `PATCH /api/songs/{id}/midi/{track}` (what to change).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MidiEdit {
    pub name: Option<String>,
    /// Play this General MIDI program from a SoundFont instead of the built-in synth.
    pub program: Option<u8>,
    pub drums: Option<bool>,
    pub synth: Option<Patch>,
    pub kit: Option<DrumKit>,
    pub notes: Option<Vec<Note>>,
    /// With `notes`: replace only the notes that start in this range of beats, [from, to).
    pub range: Option<[f64; 2]>,
    /// Semitones.
    pub transpose: Option<i32>,
}

/// Name under which the whole mix has its fader and effects.
pub const MASTER: &str = "master";

/// Name of the whole, unsplit audio among a song's layers.
pub const AUDIO_LAYER: &str = "audio";

/// Something the mixer plays: a stem, a MIDI track, or the whole audio of an unsplit song.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub name: String,
    pub path: PathBuf,
    pub mix: TrackMix,
}

/// Change a song (`PATCH /api/songs/{id}`). Absent fields stay as they are.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SongEdit {
    #[serde(default)]
    pub title: Option<String>,
    /// By track name.
    #[serde(default)]
    pub mix: Option<std::collections::BTreeMap<String, TrackMix>>,
    /// Each replaces the line of its track and parameter; without points it removes it.
    #[serde(default)]
    pub automation: Option<Vec<Automation>>,
    #[serde(default)]
    pub game: Option<GameMix>,
    /// All sections, in order.
    #[serde(default)]
    pub sections: Option<Vec<Section>>,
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
    /// Notes added by an agent, or taken from a stem.
    #[serde(default)]
    pub midi: Vec<MidiTrack>,
    /// The mix of `audio` next to MIDI tracks, while the song is not split.
    #[serde(default)]
    pub audio_mix: TrackMix,
    /// Volume and effects of the whole mix.
    #[serde(default)]
    pub master: TrackMix,
    /// Settings that change over the song.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<Automation>,
    /// Intro, verse, chorus…: a guess until someone corrects it. Empty: not known.
    #[serde(default)]
    pub sections: Vec<Section>,
    #[serde(default)]
    pub sections_by_hand: bool,
    /// None: `Song::game_mix` proposes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<GameMix>,
    /// Empty until split. Same length and rate as `audio`.
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// None if it has no steady beat, or was not measured yet.
    #[serde(default)]
    pub beats: Option<Beats>,
    #[serde(default)]
    pub beats_measured: bool,
    /// The user or an agent set the grid: never changed by measuring again.
    #[serde(default)]
    pub beats_by_hand: bool,
    /// The model can continue it from any point (set by the server).
    #[serde(default)]
    pub can_retake: bool,
    pub created_at: u64,
}

impl Song {
    pub fn is_split(&self) -> bool {
        !self.tracks.is_empty()
    }

    /// What the mixer plays, in order: the stems (or the whole audio), then the MIDI tracks.
    pub fn layers(&self) -> Vec<Layer> {
        let mut out: Vec<Layer> =
            self.tracks.iter().map(|t| Layer { name: t.name.clone(), path: t.path.clone(), mix: t.mix }).collect();
        if out.is_empty() {
            out.push(Layer { name: AUDIO_LAYER.into(), path: self.audio.clone(), mix: self.audio_mix });
        }
        out.extend(self.midi.iter().map(|m| Layer { name: m.name.clone(), path: m.path.clone(), mix: m.mix }));
        out
    }

    /// The game layers: as set, or a proposal: harmony first, then the beat, then what stands in front.
    pub fn game_mix(&self) -> GameMix {
        let names = ["calm", "danger", "boss"].map(String::from).to_vec();
        let mut g = self.game.clone().unwrap_or(GameMix { names, levels: Default::default() });
        let layers = self.layers();
        let heard = heard(&layers.iter().map(|l| l.mix).collect::<Vec<_>>());
        for (l, heard) in layers.iter().zip(heard) {
            let quiet = self.tracks.iter().any(|t| t.name == l.name && t.peak < 0.05);
            let drums = l.name == "drums" || self.midi.iter().any(|m| m.name == l.name && m.drums);
            let level = if !heard || quiet { 0 } else if drums { 2 } else if l.name == "vocals" || l.name == "guitar" { 3 } else { 1 };
            // With fewer levels than that, in the last one.
            g.levels.entry(l.name.clone()).or_insert(level.min(g.names.len() as u8));
        }
        g.levels.retain(|name, _| layers.iter().any(|l| l.name == *name));
        g
    }

    /// Every fader by name: the layers and the whole mix.
    pub fn mixes(&self) -> Vec<(String, TrackMix)> {
        self.layers().into_iter().map(|l| (l.name, l.mix)).chain([(MASTER.to_string(), self.master)]).collect()
    }

    /// The curves of one track.
    pub fn curves(&self, track: &str) -> Vec<Automation> {
        self.automation.iter().filter(|a| a.track == track).cloned().collect()
    }

    /// Put, replace or (without points) remove a curve.
    pub fn set_curve(&mut self, new: Automation) {
        self.automation.retain(|a| a.track != new.track || a.param != new.param);
        if !new.points.is_empty() {
            self.automation.push(new);
            self.automation.sort_by(|a, b| (&a.track, &a.param).cmp(&(&b.track, &b.param)));
        }
    }

    /// The mix of the layer called `name`.
    pub fn mix_mut(&mut self, name: &str) -> Option<&mut TrackMix> {
        if name == AUDIO_LAYER && self.tracks.is_empty() {
            return Some(&mut self.audio_mix);
        }
        if name == MASTER {
            return Some(&mut self.master);
        }
        let stems = self.tracks.iter_mut().map(|t| (&t.name, &mut t.mix));
        stems.chain(self.midi.iter_mut().map(|m| (&m.name, &mut m.mix))).find(|(n, _)| *n == name).map(|(_, m)| m)
    }

    /// The mix differs from `audio`: faders were moved, or a MIDI track is heard.
    pub fn is_mixed(&self) -> bool {
        // A solo on a MIDI track silences the rest, even if that track itself can't be heard.
        if self.master != TrackMix::default() || !self.automation.is_empty() || self.midi.iter().any(|m| m.mix.solo) {
            return true;
        }
        let layers = self.layers();
        let stems = layers.len() - self.midi.len();
        layers[..stems].iter().any(|l| l.mix != TrackMix::default())
            || mix_gains(&layers.iter().map(|l| l.mix).collect::<Vec<_>>())[stems..].iter().any(|g| *g != [0.0, 0.0])
    }

    /// The key the model planned, e.g. "F minor".
    pub fn key(&self) -> Option<&str> {
        match &self.source {
            SongSource::Generated { plan, .. } => plan["keyscale"].as_str(),
            SongSource::Imported { .. } => None,
        }
    }

    /// The beat grid notes are placed on: the measured one, or plain 120 BPM.
    pub fn grid(&self) -> Beats {
        self.beats.unwrap_or(Beats { bpm: 120.0, first: 0.0, per_bar: 4 })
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
    Ogg,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 4] = [ExportFormat::Flac, ExportFormat::Mp3, ExportFormat::Ogg, ExportFormat::Wav];

    pub fn ext(self) -> &'static str {
        match self {
            ExportFormat::Wav => "wav",
            ExportFormat::Flac => "flac",
            ExportFormat::Mp3 => "mp3",
            ExportFormat::Ogg => "ogg",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Wav => "WAV (16-bit)",
            ExportFormat::Flac => "FLAC (lossless)",
            ExportFormat::Mp3 => "MP3 (320 kbps)",
            ExportFormat::Ogg => "OGG (games)",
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
    /// For a DAW: silence in front so that bar lines fall on the project's, tempo and key in the
    /// file names, and a `.mid` next to each MIDI track. Not with `range`.
    #[serde(default)]
    pub daw: bool,
    /// Base file name without extension. None = a slug of the song title.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportResult {
    pub written: Vec<PathBuf>,
    /// What the user should know about it, e.g. a layer without any sound.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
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

/// What the app shows right now: how an agent knows what "this" is. Sent by the app.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct View {
    pub song_id: Option<String>,
    pub playing: bool,
    /// Seconds.
    pub position: f64,
    /// The part that repeats, in seconds.
    pub loop_range: Option<(f64, f64)>,
    /// The untouched original is heard instead of the mix.
    pub original: bool,
    /// Hearing the game layers up to this level.
    pub game_level: Option<u8>,
    /// The track being worked on: a MIDI track open in the editor, or any whose effects are open.
    pub track: Option<String>,
    /// The note selected there.
    pub note: Option<Note>,
    /// The drum piece selected there.
    pub piece: Option<String>,
    /// Bars the editor shows: the first and the last (bar 1 starts at beat 0).
    pub bars: Option<(i64, i64)>,
}

/// Something for the app to do, asked for by an agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum AppCommand {
    /// Show a song, and the editor of one of its MIDI tracks (`sound`: with the sound panel), or
    /// the effects of any track.
    Show { song_id: String, track: Option<String>, #[serde(default)] sound: bool, #[serde(default)] effects: bool },
    /// Play a song, from a moment (seconds) or where it is. `original`: None = leave the switch as it is.
    Play { song_id: String, from: Option<f64>, original: Option<bool> },
    Pause,
    /// Hear the game layers up to a level, or everything again.
    GameLevel { song_id: String, level: Option<u8> },
    /// Repeat a part in seconds, or stop repeating.
    Loop { song_id: String, range: Option<(f64, f64)> },
}

/// The last change an agent made, for the app to show next to an Undo button.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentChange {
    pub song_id: String,
    pub what: String,
    /// It was undone: offer to redo it.
    pub undone: bool,
}

/// Broadcast on `WS /events`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Job(Job),
    /// A song was added, or changed (e.g. its tracks appeared). Always the full song.
    Song(Song),
    SongDeleted { id: String },
    /// The samples there are, after one was added.
    Samples { names: Vec<String> },
    App(AppCommand),
    Agent(AgentChange),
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
