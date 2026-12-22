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
Leave lyrics empty for an instrumental. You can also add your own notes to any song with \
create_midi_track, and read what a stem plays with extract_midi.";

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
    /// For a DAW: files start on a bar line, tempo and key are in the names, MIDI tracks also come as .mid.
    #[serde(default)]
    pub daw: bool,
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
pub struct CreateMidiArgs {
    pub song_id: String,
    /// e.g. "synth lead". Gets a number if the song already has a track of that name (the answer says).
    pub name: String,
    /// A preset of the built-in synth, or of the drum machine for drums (names in list_sounds). Refine it with set_sound.
    #[serde(default)]
    pub sound: Option<String>,
    /// true: a drum part; pitches are 36 kick, 38 snare, 39 clap, 42 closed hat, 46 open hat, 45/47/50 toms, 49 crash, 51 ride.
    #[serde(default)]
    pub drums: Option<bool>,
    /// Each [start_beat, duration_beats, pitch, velocity]. Beat 0 is the first bar line; pitch 60 is middle C; velocity 1-127 may be left out (100).
    pub notes: Vec<Vec<f64>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EditMidiArgs {
    pub song_id: String,
    /// Name or id of the MIDI track.
    pub track: String,
    /// New notes, as in create_midi_track. They replace all notes, or those starting in [from_beat, to_beat).
    #[serde(default)]
    pub notes: Option<Vec<Vec<f64>>>,
    #[serde(default)]
    pub from_beat: Option<f64>,
    #[serde(default)]
    pub to_beat: Option<f64>,
    /// Semitones, up or down.
    #[serde(default)]
    pub transpose: Option<i32>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SoundArgs {
    pub song_id: String,
    /// Name or id of the MIDI track.
    pub track: String,
    /// Start from this preset (see list_sounds). Without it, from the current sound.
    #[serde(default)]
    pub preset: Option<String>,
    /// Parameters to change, e.g. {"cutoff": 800, "wave1": "square"}; for drums {"punch": 0.8, "pieces": {"kick": {"tune": -2}}}.
    #[serde(default)]
    pub change: Option<serde_json::Map<String, serde_json::Value>>,
    /// Instead: a General MIDI program (0-127) from a SoundFont, if the machine has one.
    #[serde(default)]
    pub program: Option<u8>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetMidiArgs {
    pub song_id: String,
    /// Name or id of the MIDI track.
    pub track: String,
    /// Only notes starting from this beat…
    #[serde(default)]
    pub from_beat: Option<f64>,
    /// …and before this one.
    #[serde(default)]
    pub to_beat: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TrackArgs {
    pub song_id: String,
    pub track: String,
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

fn notes(rows: Vec<Vec<f64>>) -> Result<Vec<Note>, String> {
    let note = |r: Vec<f64>| match r[..] {
        [start, duration, pitch, ref rest @ ..] if rest.len() < 2 && (0.0..128.0).contains(&pitch) => {
            let velocity = rest.first().copied().unwrap_or(100.0).clamp(1.0, 127.0) as u8;
            Ok(Note { start, duration, pitch: pitch as u8, velocity })
        }
        _ => Err(format!("bad note {r:?}: expected [start_beat, duration_beats, pitch 0-127, velocity]")),
    };
    rows.into_iter().map(note).collect()
}

/// 32-bit numbers as people write them: 0.05, not 0.05000000074505806.
fn short(mut v: serde_json::Value) -> serde_json::Value {
    match &mut v {
        serde_json::Value::Object(m) => m.values_mut().for_each(|x| *x = short(x.take())),
        serde_json::Value::Number(n) => return json!((n.as_f64().unwrap_or(0.0) * 1e4).round() / 1e4),
        _ => {}
    }
    v
}

fn no_track(song: &Song) -> String {
    err(format!("no such MIDI track; there are {:?}", song.midi.iter().map(|m| &m.name).collect::<Vec<_>>()))
}

fn preset(edit: &mut MidiEdit, drums: bool, name: &str) -> Result<(), String> {
    let known = if drums {
        edit.kit = DrumKit::preset(name);
        edit.kit.is_some()
    } else {
        edit.synth = Patch::preset(name);
        edit.synth.is_some()
    };
    if known { Ok(()) } else { Err(format!("no {} preset {name:?}: see list_sounds", if drums { "drum" } else { "synth" })) }
}

/// Merge parameters into the edit's sound; drum pieces are merged one by one.
fn change_sound(edit: &mut MidiEdit, change: serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    fn merge(into: &mut serde_json::Value, from: serde_json::Value) {
        match (into, from) {
            (serde_json::Value::Object(into), serde_json::Value::Object(from)) => {
                for (k, v) in from {
                    merge(into.entry(k).or_insert(serde_json::Value::Null), v);
                }
            }
            (into, from) => *into = from,
        }
    }
    let mut sound = match &edit.kit { Some(k) => json!(k), None => json!(edit.synth) };
    merge(&mut sound, change.into());
    if edit.kit.is_some() {
        edit.kit = Some(serde_json::from_value(sound).map_err(|e| e.to_string())?);
    } else {
        edit.synth = Some(serde_json::from_value(sound).map_err(|e| e.to_string())?);
    }
    Ok(())
}

/// A MIDI track without its notes.
fn midi_summary(song: &Song, id: &str) -> serde_json::Value {
    let Some(m) = song.midi.iter().find(|m| m.id == id) else { return json!(null) };
    json!({"song_id": song.id, "id": m.id, "track": m.name, "drums": m.drums, "sound": short(if m.drums { json!(m.kit) } else { json!(m.synth) }), "note_count": m.notes.len(), "grid": song.grid()})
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

    #[tool(description = "Write down the notes of one stem of a split song as a new MIDI track, muted at first. Drums become kick, snare and hi-hat hits (hats under other hits are missed). Returns a job; poll get_job, then read the notes with get_midi_track.")]
    async fn extract_midi(&self, Parameters(a): Parameters<TrackArgs>) -> String {
        queued(self.state.submit(JobSpec::Transcribe { song_id: a.song_id, track: a.track }).await)
    }

    #[tool(description = "The notes of a MIDI track as [start_beat, duration_beats, pitch, velocity], and the song's beat grid. Long tracks: ask for a range of beats.")]
    async fn get_midi_track(&self, Parameters(a): Parameters<GetMidiArgs>) -> String {
        let Some(song) = self.state.song(&a.song_id).await else { return err("no such song") };
        let Some(m) = song.midi.iter().find(|m| m.id == a.track || m.name == a.track) else {
            return no_track(&song);
        };
        let range = a.from_beat.unwrap_or(f64::NEG_INFINITY)..a.to_beat.unwrap_or(f64::INFINITY);
        let rows: Vec<_> = m.notes.iter().filter(|n| range.contains(&n.start)).map(|n| json!([n.start, n.duration, n.pitch, n.velocity])).collect();
        let mut out = midi_summary(&song, &m.id);
        out["key"] = song.key().into();
        out["beats_in_song"] = json!(song.grid().at(song.duration_secs).floor());
        out["notes"] = rows.into();
        out.to_string()
    }

    #[tool(description = "Compose a new MIDI track for a song: a bassline, counter-melody, pad, arpeggio, drum part… It plays in time with the song through the built-in synth or drum machine, and the user sees and hears it live. Look at the grid and key first (list_songs, or get_midi_track of an extracted stem).")]
    async fn create_midi_track(&self, Parameters(a): Parameters<CreateMidiArgs>) -> String {
        let notes = match notes(a.notes) { Ok(n) => n, Err(e) => return err(e) };
        let mut edit = MidiEdit { name: Some(a.name), drums: a.drums, notes: Some(notes), ..Default::default() };
        if let Some(sound) = &a.sound
            && let Err(e) = preset(&mut edit, a.drums == Some(true), sound)
        {
            return err(e);
        }
        match self.state.write_midi(&a.song_id, None, edit, None).await {
            Ok((song, id)) => text(midi_summary(&song, &id)),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Change a MIDI track: rewrite all or some bars, transpose, rename. Use set_sound for its sound and set_mix for its volume.")]
    async fn edit_midi_track(&self, Parameters(a): Parameters<EditMidiArgs>) -> String {
        let notes = match a.notes.map(notes).transpose() { Ok(n) => n, Err(e) => return err(e) };
        let range = (a.from_beat.is_some() || a.to_beat.is_some()).then(|| [a.from_beat.unwrap_or(f64::MIN), a.to_beat.unwrap_or(f64::MAX)]);
        let edit = MidiEdit { name: a.name, notes, range, transpose: a.transpose, ..Default::default() };
        match self.state.write_midi(&a.song_id, Some(&a.track), edit, None).await {
            Ok((song, id)) => text(midi_summary(&song, &id)),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "The built-in synth and drum machine: every parameter with its range and meaning, and the presets.")]
    async fn list_sounds(&self) -> String {
        fn table<T>(params: &[sound::Param<T>]) -> Vec<serde_json::Value> {
            params.iter().map(|p| json!([p.key, p.min, p.max, p.help])).collect()
        }
        let names = |v: Vec<&str>| v.join(", ");
        json!({
            "synth": {
                "presets": names(Patch::presets().iter().map(|p| p.0).collect()),
                "wave1, wave2": names(Wave::ALL.map(Wave::name).to_vec()),
                "params [name, min, max, meaning]": table(Patch::PARAMS),
            },
            "drums": {
                "presets": names(DrumKit::presets().iter().map(|p| p.0).collect()),
                "params [name, min, max, meaning]": table(DrumKit::PARAMS),
                "pieces [pitch, name]": sound::DRUM_PIECES,
                "params of each piece": table(DrumPiece::PARAMS),
            },
        })
        .to_string()
    }

    #[tool(description = "Design the sound of a MIDI track: pick a preset and/or change parameters of the built-in synth or drum machine (see list_sounds). The user hears it at once. Returns the full sound.")]
    async fn set_sound(&self, Parameters(a): Parameters<SoundArgs>) -> String {
        let Some(song) = self.state.song(&a.song_id).await else { return err("no such song") };
        let Some(m) = song.midi.iter().find(|m| m.id == a.track || m.name == a.track) else { return no_track(&song) };
        let mut edit = MidiEdit { program: a.program, ..Default::default() };
        if a.program.is_none() {
            if m.drums { edit.kit = Some(m.kit.clone().unwrap_or_default()) } else { edit.synth = Some(m.synth.clone().unwrap_or_else(|| Patch::for_program(m.program))) }
            if let Some(name) = &a.preset
                && let Err(e) = preset(&mut edit, m.drums, name)
            {
                return err(e);
            }
            if let Some(change) = a.change
                && let Err(e) = change_sound(&mut edit, change)
            {
                return err(e);
            }
        }
        match self.state.write_midi(&a.song_id, Some(&m.id), edit, None).await {
            Ok((song, id)) => text(midi_summary(&song, &id)),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Remove a MIDI track (name or id) from a song.")]
    async fn delete_midi_track(&self, Parameters(a): Parameters<TrackArgs>) -> String {
        match self.state.delete_midi(&a.song_id, &a.track).await {
            Ok(_) => text(json!({"deleted": a.track})),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[tool(description = "Split an existing song into tracks (vocals, drums, bass, guitar, piano, other). Returns a job; poll get_job.")]
    async fn split_tracks(&self, Parameters(a): Parameters<SongArgs>) -> String {
        queued(self.state.submit(JobSpec::Split { song_id: a.song_id }).await)
    }

    #[tool(description = "Status of a job: status (queued/running/done/failed/cancelled), stage, progress 0-1, error, split_job_id (after generate_music with then_split), and the song (with file paths) once known.")]
    async fn get_job(&self, Parameters(a): Parameters<IdArgs>) -> String {
        let Some(job) = self.state.job(&a.id) else { return err("no such job") };
        let kind = match job.spec { JobSpec::Generate(_) => "generate", JobSpec::Import(_) => "import", JobSpec::Retake { .. } => "retake", JobSpec::Transcribe { .. } => "extract_midi", JobSpec::Split { .. } => "split" };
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
            // Notes can be thousands: get_midi_track has them.
            let song = Song { midi: song.midi.into_iter().map(|m| MidiTrack { notes: vec![], ..m }).collect(), ..song };
            out["song"] = json!(song);
        }
        text(out)
    }

    #[tool(description = "List songs, newest first: id, title, duration, whether it is split, audio and track paths.")]
    async fn list_songs(&self) -> String {
        let songs = self.state.songs.read().await;
        text(songs.iter().map(|s| json!({
            "id": s.id, "title": s.title, "duration_secs": s.duration_secs, "split": s.is_split(), "can_retake": s.can_retake, "beats": s.beats, "key": s.key(), "midi": s.midi.iter().map(|m| json!({"id": m.id, "track": m.name, "note_count": m.notes.len(), "mix": m.mix})).collect::<Vec<_>>(),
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
            daw: a.daw,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_changes_merge() {
        let change = |v: serde_json::Value| v.as_object().unwrap().clone();
        let mut e = MidiEdit { kit: DrumKit::preset("808"), ..Default::default() };
        change_sound(&mut e, change(json!({"drive": 0.9, "pieces": {"kick": {"tune": 1}, "clap": {"level": 0.5}}}))).unwrap();
        let k = e.kit.unwrap();
        assert_eq!((k.drive, k.piece("kick").tune, k.piece("kick").decay, k.piece("clap").level), (0.9, 1.0, 2.8, 0.5));
        let mut e = MidiEdit { synth: Patch::preset("lead"), ..Default::default() };
        assert!(change_sound(&mut e, change(json!({"cutof": 1}))).unwrap_err().contains("cutof"));
        assert!(change_sound(&mut e, change(json!({"wave1": "banana"}))).is_err());
    }
}
