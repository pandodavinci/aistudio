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
use anyhow::{Context, bail};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use studio_core::*;

use crate::state::Shared;

const INSTRUCTIONS: &str = "Studio is a music studio on this computer. The user has its app (a sequencer) \
open next to you; you are the second way to control the same thing. Whatever you do shows and sounds in the \
app at once. The user may know nothing about music: they say what they feel (\"warmer\", \"I don't like the \
bass\"), you do the rest and explain in plain words, without jargon.

THIS: when they say this song, this track, this note or this part, call get_view: it tells what is open, \
selected, looped and playing. Every song_id and track may be left out: they default to what is open.

YOU CAN'T HEAR: describe_song gives chords and energy per bar, listen measures how a track sounds. Listen before \
and after a change of sound, to check that it went the way you meant. The user's ears decide: play it for them \
(play, with a loop on the part that changed) and ask.

CHANGES are undoable (undo, redo), and the app shows an Undo button. To let them compare, use undo and redo.

NEW MUSIC: generate_music needs a caption (genre, mood, instruments, tempo, kind of voice) and lyrics that you \
write, with [Verse]/[Chorus]/[Bridge] tags; none = instrumental. Pick length, tempo and key yourself unless told. \
It runs on the GPU: about 1-2 min to load the model the first time, then faster than real time. Follow it with \
get_job and wait_secs, then play it.

REPLACING A PART (\"I don't like the bass\"): split_tracks if needed, extract_midi on that track, mute the original \
with set_mix and unmute the notes, then shape them: set_sound for the sound, edit_midi_track or write_beat for \
what is played, listen to compare, play.

FROM WORDS TO SOUND (set_sound; ranges in list_sounds): warmer, rounder, darker = lower cutoff, less resonance, \
triangle or sine waves, a little sub. Brighter, clearer = higher cutoff. Fatter, bigger = more detune, sub, \
chorus. Punchier, snappier = short attack, more sweep with a short sweep_time, less sustain; drums: punch up, \
decay down. Softer = longer attack, lower cutoff, lower velocity. Dirtier, aggressive = drive, resonance. Dreamy, \
far away = reverb, delay, longer release, lower volume. Dry, close = no reverb or delay. Metallic, glassy = fm. \
Retro game = square waves, no effects (preset chip). Heavier kick = tune down, decay up. \n\n\
RECORDED TRACKS (vocals, guitar, original drums): their notes can't be changed, but their sound can, with \
set_effects. Warmer voice = low +3..5, high -4..-6, warmth 0.3-0.5. Clearer = mid +3 at 3000-4000 Hz, high up, \
low_cut 100. Muddy = mid -3 at 300, low_cut up. Harsh = mid -3 at 3000. More present, steady = compressor \
(threshold -24, ratio 3). Punchier drums = compressor (threshold -22, ratio 4) with slow attack (35), fast release (60). Closer = compressor, \
less reverb. Farther = reverb, less high. Bigger = width 1.3, reverb. The same effects work on synth tracks. A \
track that disappears behind another: cut the other one where they meet, or lower it. \n\n\
SECTIONS: people say \"the chorus\", \"the second verse\". describe_song and get_view list them; play, set_loop and \
listen take a section; for the others use its bars. arrange_song makes a new song from them.\n\n\
GAMES: when the music is for a video game, offer game_layers: calm, danger, boss from one song.\n\n\
THE WHOLE SONG: track \"master\" is the whole mix; set_effects with preset \"finished\" at the end of the work. \
automate lets a setting change over the song.\n\nChange two or three \
things, clearly enough to be heard, rather than everything a little.";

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
pub struct JobArgs {
    pub id: String,
    /// Wait up to this many seconds (at most 50) for the job to finish before answering.
    #[serde(default)]
    pub wait_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ShowArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Open the editor of this MIDI track (name or id).
    #[serde(default)]
    pub track: Option<String>,
    /// With its sound panel.
    #[serde(default)]
    pub sound: bool,
    /// Instead of the notes, open the effects of that track: any track, stems too.
    #[serde(default)]
    pub effects: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SampleArgs {
    /// Name for it, e.g. "dusty snare".
    pub name: String,
    /// An audio file on this computer (absolute path).
    #[serde(default)]
    pub path: Option<String>,
    /// Or cut it out of a song: id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// From this track ("drums"…). Left out: the whole song.
    #[serde(default)]
    pub track: Option<String>,
    /// Seconds. Left out: the loop set in the app. A single hit lasts about 0.2-0.5 s.
    #[serde(default)]
    pub from_secs: Option<f64>,
    #[serde(default)]
    pub to_secs: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SectionArg {
    /// Intro, Verse, Chorus, Bridge, Break, Build, Drop, Outro… Numbers are added.
    pub name: String,
    /// First bar (1 = the first). It lasts until the next section.
    pub from_bar: i64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SectionsArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// All of them, in order.
    pub sections: Vec<SectionArg>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ArrangeArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// The new order: names of sections ("Verse 1") or bars ("9-16", counted from 1). A part may come more than once.
    pub parts: Vec<String>,
    /// Title of the new song.
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct GameArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Which track comes in at which level: 1 = the calmest, 0 = not in the game. Tracks left out stay as they are (describe_song shows them).
    #[serde(default)]
    pub levels: Option<std::collections::BTreeMap<String, u8>>,
    /// Names of the levels from calm to intense, 1 to 6. Default calm, danger, boss.
    #[serde(default)]
    pub names: Option<Vec<String>>,
    /// Let the user hear the song as at this level, or 0 for the normal song again.
    #[serde(default)]
    pub hear_level: Option<u8>,
    /// Write the files into this folder (absolute): one loop per level, a .json and a how-to for Godot, Unity, FMOD.
    #[serde(default)]
    pub export_to: Option<String>,
    /// Which part loops: a section, or bars like "9-16". Default: the loop set in the app, else the whole song.
    #[serde(default)]
    pub part: Option<String>,
    /// "ogg" (default), "wav" or "flac".
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AutomateArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Any track, or "master" for the whole mix. Left out: the one open in the app.
    #[serde(default)]
    pub track: Option<String>,
    /// "volume", "pan" or any effect number: "high_cut" (the filter to open and close), "low_cut", "echo", "reverb", "warmth"…
    pub param: String,
    /// [[bar, value], …]: straight lines between them. Bars count from 1 and may have fractions (bar 5, beat 3 of 4 = 5.5). Two points at the same bar jump. The value holds before the first and after the last. An empty list removes the curve: the fixed value counts again.
    pub points: Vec<(f64, f32)>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EffectArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Any track: a stem ("vocals", "drums"…), a MIDI track, or "master" for the whole mix (presets "finished", "loud"… make a song sound done). Left out: the one open in the app.
    #[serde(default)]
    pub track: Option<String>,
    /// Start from this preset (list_sounds, effects). Without it, from the effects it has.
    #[serde(default)]
    pub preset: Option<String>,
    /// Take all effects off first.
    #[serde(default)]
    pub reset: bool,
    /// Numbers to change, e.g. {"low": 3, "high": -2, "warmth": 0.3}.
    #[serde(default)]
    pub change: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PlayArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Start at this bar (1 = the first). Left out: go on from where it is.
    #[serde(default)]
    pub from_bar: Option<i64>,
    /// Or a section by name ("Chorus 1"), repeated until told otherwise.
    #[serde(default)]
    pub section: Option<String>,
    /// Or at this second.
    #[serde(default)]
    pub from_secs: Option<f64>,
    /// Repeat this many bars from from_bar on, until told otherwise.
    #[serde(default)]
    pub loop_bars: Option<i64>,
    /// true: hear the untouched original; false: the mix with all changes.
    #[serde(default)]
    pub original: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LoopArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// A section to repeat, by name.
    #[serde(default)]
    pub section: Option<String>,
    /// Or the first bar to repeat (1 = the first). Neither: stop repeating.
    #[serde(default)]
    pub from_bar: Option<i64>,
    /// How many bars. Default 4.
    #[serde(default)]
    pub bars: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListenArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// A stem or MIDI track, or "mix" for everything as mixed. Left out: the track open in the editor, else the mix.
    #[serde(default)]
    pub track: Option<String>,
    /// Only this section, by name.
    #[serde(default)]
    pub section: Option<String>,
    /// Or only from this bar (1 = the first)…
    #[serde(default)]
    pub from_bar: Option<i64>,
    /// …for this many bars.
    #[serde(default)]
    pub bars: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct BeatArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Name or id of the drum track. Left out: the one open in the editor. If the song has no drum track of this name, it is made.
    #[serde(default)]
    pub track: Option<String>,
    /// By piece (kick, snare, clap, rim, closed hat, open hat, low tom, mid tom, high tom, crash, ride, cowbell), one character per sixteenth: X hard, x normal, o soft, . nothing. 16 = one 4/4 bar; the row repeats. Pieces not given stay as they are; "." empties one. e.g. {"kick": "x...x...x...x...", "closed hat": "x.o."}
    pub pattern: std::collections::BTreeMap<String, String>,
    /// First bar to write (1 = the first). Default 1.
    #[serde(default)]
    pub from_bar: Option<i64>,
    /// How many bars. Default: to the end of the song.
    #[serde(default)]
    pub bars: Option<i64>,
    /// A drum machine preset for a new track (list_sounds).
    #[serde(default)]
    pub sound: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteSongArgs {
    /// Song id. Never guessed: must be given.
    pub song_id: String,
    /// The exact title of that song, to be sure it is the right one.
    pub title: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GridArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Move the bar lines by this many beats (they were measured, and may start on the wrong beat).
    #[serde(default)]
    pub shift_beats: Option<f64>,
    #[serde(default)]
    pub bpm: Option<f64>,
    #[serde(default)]
    pub beats_per_bar: Option<u32>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct UndoArgs {
    /// Song id or title. Left out: whatever was changed last.
    #[serde(default)]
    pub song_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SongArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExportArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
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

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct MixArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Track name, e.g. "vocals", "drums", "bass", or a MIDI track. Left out: the one open in the editor.
    #[serde(default)]
    pub track: Option<String>,
    /// Put every track of the song back to normal first.
    #[serde(default)]
    pub reset_all: bool,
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
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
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
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Name or id of the MIDI track. Left out: the one open in the editor.
    #[serde(default)]
    pub track: Option<String>,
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
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Name or id of the MIDI track. Left out: the one open in the editor.
    #[serde(default)]
    pub track: Option<String>,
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
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Name or id of the MIDI track. Left out: the one open in the editor.
    #[serde(default)]
    pub track: Option<String>,
    /// Only notes starting from this beat…
    #[serde(default)]
    pub from_beat: Option<f64>,
    /// …and before this one.
    #[serde(default)]
    pub to_beat: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TrackArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    pub track: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RetakeArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
    /// Keep the song up to this point (seconds); everything after is generated again.
    pub from_secs: f64,
    #[serde(default)]
    pub seed: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RenameArgs {
    /// Song id or title. Left out: the song open in the app.
    #[serde(default)]
    pub song_id: Option<String>,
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
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| *x = short(x.take())),
        serde_json::Value::Number(n) => return json!((n.as_f64().unwrap_or(0.0) * 1e4).round() / 1e4),
        _ => {}
    }
    v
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

fn problem(e: anyhow::Error) -> String {
    err(format!("{e:#}"))
}

/// `?` for tools: the error becomes the answer.
macro_rules! ok {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => return problem(e.into()),
        }
    };
}

/// Bars as people count them (1 = the first) to seconds.
fn bar_secs(song: &Song, bar: i64) -> f64 {
    let g = song.grid();
    g.secs((bar - 1) as f64 * g.per_bar as f64).clamp(0.0, song.duration_secs)
}

/// A section by name, or bars like "9-16" (counted from 1).
fn part(song: &Song, what: &str) -> anyhow::Result<Section> {
    let bars = what.split_once('-').and_then(|(a, b)| Some((a.trim().parse::<i64>().ok()?, b.trim().parse::<i64>().ok()?)));
    if let Some((a, b)) = bars {
        if a < 1 || b < a {
            bail!("{what:?}: bars go from 1 up, like \"9-16\"");
        }
        return Ok(Section { name: "Part".into(), bar: a - 1, bars: b - a + 1 });
    }
    let w = what.trim().to_lowercase();
    let found = song.sections.iter().find(|s| s.name.to_lowercase() == w).or_else(|| song.sections.iter().find(|s| s.kind().to_lowercase() == w));
    found.cloned().with_context(|| format!("no section {what:?}: there are {:?}", song.sections.iter().map(|s| &s.name).collect::<Vec<_>>()))
}

fn part_secs(song: &Song, p: &Section) -> (f64, f64) {
    (bar_secs(song, p.bar + 1), bar_secs(song, p.bar + p.bars + 1))
}

/// "bar 5, beat 2" of a moment.
fn bar_beat(song: &Song, secs: f64) -> String {
    let g = song.grid();
    let beat = g.at(secs);
    let bar = (beat / g.per_bar as f64).floor();
    format!("bar {}, beat {}", bar as i64 + 1, (beat - bar * g.per_bar as f64).floor() as i64 + 1)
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

impl StudioMcp {
    async fn undo_redo(&self, a: UndoArgs, redo: bool) -> String {
        let song = match &a.song_id { Some(_) => Some(ok!(self.song(&a.song_id).await).id), None => None };
        let c = ok!(self.state.undo(song.as_deref(), redo).await);
        text(json!({if redo { "redone" } else { "undone" }: c.what, "song_id": c.song_id}))
    }

    /// The song meant: by id, by title, or the one open in the app.
    async fn song(&self, which: &Option<String>) -> anyhow::Result<Song> {
        let Some(w) = which else {
            let open = self.state.view().and_then(|v| v.song_id).context("no song is open in the app: say which one (list_songs)")?;
            return self.state.song(&open).await.context("the open song is gone");
        };
        if let Some(s) = self.state.song(w).await {
            return Ok(s);
        }
        let songs = self.state.songs.read().await;
        let named = |f: &dyn Fn(&str) -> bool| songs.iter().filter(|s| f(&s.title.to_lowercase())).cloned().collect::<Vec<_>>();
        let w = w.to_lowercase();
        let mut found = named(&|t| t == w);
        if found.is_empty() {
            found = named(&|t| t.contains(&w));
        }
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => bail!("no song {w:?}; there are {:?}", songs.iter().map(|s| &s.title).collect::<Vec<_>>()),
            _ => bail!("several songs match {w:?}: use the id of one of {:?}", found.iter().map(|s| (&s.id, &s.title)).collect::<Vec<_>>()),
        }
    }

    /// The MIDI track meant: by id, by name, or the one open in the editor.
    fn midi<'a>(&self, song: &'a Song, which: &Option<String>) -> anyhow::Result<&'a MidiTrack> {
        let open = self.state.view().filter(|v| v.song_id.as_ref() == Some(&song.id)).and_then(|v| v.track);
        let w = which.clone().or(open).context("which track? None is open in the editor")?;
        let found = song.midi.iter().find(|m| m.id == w || m.name == w);
        found.with_context(|| format!("no MIDI track {w:?}; there are {:?}", song.midi.iter().map(|m| &m.name).collect::<Vec<_>>()))
    }

    /// Any track meant: by name (a MIDI track also by id), or the one open in the app.
    fn any_track(&self, song: &Song, which: &Option<String>) -> anyhow::Result<String> {
        let open = self.state.view().filter(|v| v.song_id.as_ref() == Some(&song.id)).and_then(|v| v.track);
        let w = which.clone().or(open).context("which track? None is open in the app")?;
        let w = song.midi.iter().find(|m| m.id == w).map_or(w, |m| m.name.clone());
        let names: Vec<String> = song.mixes().into_iter().map(|(n, _)| n).collect();
        if !names.contains(&w) {
            bail!("no track {w:?}; there are {names:?}");
        }
        Ok(w)
    }

    /// Change a MIDI track, remember how to undo it, and describe the track.
    async fn write(&self, before: &Song, track: Option<&str>, edit: MidiEdit, what: String) -> anyhow::Result<serde_json::Value> {
        let (after, id) = self.state.write_midi(&before.id, track, edit, None).await?;
        self.state.agent_changed(before, &after, &what);
        Ok(midi_summary(&after, &id))
    }

    async fn view_text(&self, v: View) -> serde_json::Value {
        let Some(song) = (match &v.song_id { Some(id) => self.state.song(id).await, None => None }) else {
            return json!({"app_open": true, "song": null, "hint": "no song is open"});
        };
        let track = v.track.as_ref().and_then(|t| song.midi.iter().find(|m| &m.name == t));
        json!({
            "app_open": true,
            "song": {"id": song.id, "title": song.title, "duration_secs": song.duration_secs},
            "playing": v.playing, "position": bar_beat(&song, v.position), "position_secs": (v.position * 100.0).round() / 100.0,
            "hearing": if v.original { "the untouched original" } else { "the mix" },
            "loop": v.loop_range.map(|(a, b)| json!({"from": bar_beat(&song, a + 0.01), "secs": [a, b]})),
            "open_track": v.track.as_ref().map(|name| match track {
                Some(m) => json!({"track": m.name, "drums": m.drums, "note_count": m.notes.len()}),
                None => json!({"track": name, "kind": "recorded audio, its effects are open"}),
            }),
            "selected_note [start_beat, duration, pitch, velocity]": v.note.map(|n| json!([n.start, n.duration, n.pitch, n.velocity])),
            "selected_drum": v.piece.filter(|_| track.is_some_and(|m| m.drums)),
            "bars_shown_in_editor": v.bars,
            "hearing_game_level": v.game_level,
            "sections": song.sections.iter().map(|s| format!("{}: bars {}-{}", s.name, s.bar + 1, s.bar + s.bars)).collect::<Vec<_>>(),
            "tracks": song.layers().iter().map(|l| json!({"track": l.name, "mix": short(json!(l.mix))})).collect::<Vec<_>>(),
        })
    }
}

#[tool_router]
impl StudioMcp {
    fn new(state: Shared) -> Self {
        Self { state, tool_router: Self::tool_router() }
    }

    #[tool(description = "What the user sees in the app right now: the open song, the track open in the editor, the selected note or drum, the loop, whether it plays and where. Call it whenever they say \"this\".")]
    async fn get_view(&self) -> String {
        match self.state.view() {
            Some(v) => text(self.view_text(v).await),
            None => text(json!({"app_open": false, "hint": "show or play opens the app"})),
        }
    }

    #[tool(description = "Show a song in the app, and optionally open one of its MIDI tracks in the editor. Opens the app if it is closed.")]
    async fn show(&self, Parameters(a): Parameters<ShowArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        // (what to open, how the view will call it)
        let track = match &a.track {
            None => None,
            Some(_) if a.effects => { let n = ok!(self.any_track(&song, &a.track)); Some((n.clone(), n)) }
            Some(_) => { let m = ok!(self.midi(&song, &a.track)); Some((m.id.clone(), m.name.clone())) }
        };
        let show = AppCommand::Show { song_id: song.id.clone(), track: track.as_ref().map(|t| t.0.clone()), sound: a.sound, effects: a.effects };
        let done = |v: &View| v.song_id.as_ref() == Some(&song.id) && track.as_ref().is_none_or(|t| v.track.as_ref() == Some(&t.1));
        text(self.view_text(ok!(self.state.steer(vec![show], done).await)).await)
    }

    #[tool(description = "Play a song out loud in the app for the user, from a bar if given, looping some bars if asked. Opens the app if it is closed.")]
    async fn play(&self, Parameters(a): Parameters<PlayArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let section = match &a.section { Some(p) => Some(part_secs(&song, &ok!(part(&song, p)))), None => None };
        let from = section.map(|s| s.0).or(a.from_bar.map(|b| bar_secs(&song, b))).or(a.from_secs);
        let mut commands = vec![];
        if let Some(range) = section {
            commands.push(AppCommand::Loop { song_id: song.id.clone(), range: Some(range) });
        }
        if let Some(bars) = a.loop_bars {
            let first = a.from_bar.unwrap_or(1);
            commands.push(AppCommand::Loop { song_id: song.id.clone(), range: Some((bar_secs(&song, first), bar_secs(&song, first + bars.max(1)))) });
        }
        commands.push(AppCommand::Play { song_id: song.id.clone(), from: from.or(a.loop_bars.map(|_| bar_secs(&song, 1))), original: a.original });
        let looped = a.loop_bars.is_some() || section.is_some();
        let done = |v: &View| v.playing && v.song_id.as_ref() == Some(&song.id) && (!looped || v.loop_range.is_some());
        text(self.view_text(ok!(self.state.steer(commands, done).await)).await)
    }

    #[tool(description = "Pause the music.")]
    async fn pause(&self) -> String {
        if self.state.view().is_none_or(|v| !v.playing) {
            return text(json!({"playing": false}));
        }
        text(self.view_text(ok!(self.state.steer(vec![AppCommand::Pause], |v| !v.playing).await)).await)
    }

    #[tool(description = "Repeat some bars of a song in the app, or stop repeating (no from_bar).")]
    async fn set_loop(&self, Parameters(a): Parameters<LoopArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let range = match &a.section {
            Some(p) => Some(part_secs(&song, &ok!(part(&song, p)))),
            None => a.from_bar.map(|b| (bar_secs(&song, b), bar_secs(&song, b + a.bars.unwrap_or(4).max(1)))),
        };
        let command = AppCommand::Loop { song_id: song.id.clone(), range };
        text(self.view_text(ok!(self.state.steer(vec![command], |v| v.loop_range.is_some() == range.is_some()).await)).await)
    }

    #[tool(description = "What happens in a song, bar by bar: tempo, key, chords, and how loud each track is over time. Read it before writing notes that must fit. Takes a few seconds.")]
    async fn describe_song(&self, Parameters(a): Parameters<SongArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        text(ok!(self.state.describe_song(&song.id).await))
    }

    #[tool(description = "Your ears: how a track or the whole mix sounds, measured (loudness, brightness, balance from deep to high, width, punch) and in words. Compare before and after a change, or one track with another.")]
    async fn listen(&self, Parameters(a): Parameters<ListenArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let open = self.state.view().filter(|v| v.song_id.as_ref() == Some(&song.id)).and_then(|v| v.track);
        let track = a.track.or(open).filter(|t| t != "mix" && t != MASTER);
        let range = match &a.section {
            Some(p) => Some(part_secs(&song, &ok!(part(&song, p)))),
            None => a.from_bar.map(|b| (bar_secs(&song, b), a.bars.map_or(song.duration_secs, |n| bar_secs(&song, b + n.max(1))))),
        };
        let mut out = short(ok!(self.state.describe_sound(&song.id, track.as_deref(), range).await));
        out["track"] = json!(track.unwrap_or("mix".into()));
        text(out)
    }

    #[tool(description = "Write or change a drum part as text patterns, over any number of bars. Only the pieces given are replaced. Makes the drum track if the song has none.")]
    async fn write_beat(&self, Parameters(a): Parameters<BeatArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let grid = song.grid();
        let found = self.midi(&song, &a.track).ok().filter(|m| m.drums).or_else(|| song.midi.iter().find(|m| m.drums && a.track.is_none())).cloned();
        if found.is_none() && a.track.as_ref().is_some_and(|t| song.midi.iter().any(|m| &m.name == t || &m.id == t)) {
            return err("that track is not a drum track");
        }
        let first = a.from_bar.unwrap_or(1) - 1;
        let per_bar = grid.per_bar as f64;
        let end = a.bars.map_or((grid.at(song.duration_secs) / per_bar).floor(), |n| (first + n.max(1)) as f64);
        let mut notes = found.as_ref().map(|m| m.notes.clone()).unwrap_or_default();
        if let Err(e) = beat::write(&mut notes, &a.pattern, first as f64 * per_bar, end * per_bar) {
            return err(e);
        }
        let mut edit = MidiEdit { notes: Some(notes), ..Default::default() };
        if found.is_none() {
            (edit.name, edit.drums) = (Some(a.track.unwrap_or("beat".into())), Some(true));
        }
        if let Some(sound) = &a.sound
            && let Err(e) = preset(&mut edit, true, sound)
        {
            return err(e);
        }
        let what = found.as_ref().map_or("new beat".to_string(), |m| format!("beat of {}", m.name));
        let mut out = ok!(self.write(&song, found.as_ref().map(|m| m.id.as_str()), edit, what).await);
        out.as_object_mut().unwrap().remove("sound");
        text(out)
    }

    #[tool(description = "Put effects on any track, recorded or synth: equalizer, compressor, warmth, stereo width, echo in time, reverb. This is how to change the sound of recorded tracks (warmer vocals, punchier drums). Only the given numbers change. Heard at once. Returns the effects.")]
    async fn set_effects(&self, Parameters(a): Parameters<EffectArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let track = ok!(self.any_track(&song, &a.track));
        let now = song.mixes().into_iter().find(|(n, _)| *n == track).map(|(_, m)| m.fx).unwrap_or_default();
        let mut fx = if a.reset { Fx::default() } else { now };
        if let Some(p) = &a.preset {
            fx = ok!(Fx::preset(p).with_context(|| format!("no effect preset {p:?}: there are {:?}", Fx::presets().iter().map(|p| p.0).collect::<Vec<_>>())));
        }
        if let Some(change) = a.change {
            let mut v = json!(fx);
            v.as_object_mut().unwrap().extend(change);
            fx = ok!(serde_json::from_value(v));
        }
        let after = ok!(self.state.edit_track_mix(&song.id, &track, |m| m.fx = fx).await);
        self.state.agent_changed(&song, &after, &format!("effects of {track}"));
        let fx = after.mixes().into_iter().find(|(n, _)| *n == track).map(|(_, m)| m.fx).unwrap_or_default();
        text(json!({"track": track, "effects": short(json!(fx)), "heard": fx.is_heard()}))
    }

    #[tool(description = "Let a setting of a track change over the song: a filter that opens, a fade, echo on the last word only, more room in the chorus. Replaces the curve of that setting. Return to the normal value yourself with more points.")]
    async fn automate(&self, Parameters(a): Parameters<AutomateArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let track = ok!(self.any_track(&song, &a.track));
        let per_bar = song.grid().per_bar as f64;
        let points = a.points.iter().map(|(bar, v)| ((bar - 1.0) * per_bar, *v)).collect();
        let curve = Automation { track: track.clone(), param: a.param.clone(), points };
        let after = ok!(self.state.edit_song(&song.id, SongEdit { automation: Some(vec![curve]), ..Default::default() }).await);
        self.state.agent_changed(&song, &after, &format!("{} of {track} over time", a.param.replace('_', " ")));
        let curves: Vec<_> = after.curves(&track).iter().map(|c| json!({c.param.clone(): c.points.iter().map(|(b, v)| json!([(b / per_bar + 1.0), v])).collect::<Vec<_>>()})).collect();
        text(json!({"track": track, "curves [bar, value]": short(json!({"c": curves}))["c"]}))
    }

    #[tool(description = "Name the sections of a song and say where they begin. What describe_song shows is only a guess: correct it with the lyrics, the energy and the chords, or with what the user says.")]
    async fn set_sections(&self, Parameters(a): Parameters<SectionsArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let bars = (song.grid().at(song.duration_secs) / song.grid().per_bar as f64).ceil() as i64;
        let sections = a.sections.iter().map(|s| Section { name: s.name.clone(), bar: s.from_bar - 1, bars: (bars - s.from_bar + 1).max(1) }).collect();
        let after = ok!(self.state.edit_song(&song.id, SongEdit { sections: Some(sections), ..Default::default() }).await);
        self.state.agent_changed(&song, &after, "sections");
        text(after.sections.iter().map(|s| format!("{}: bars {}-{}", s.name, s.bar + 1, s.bar + s.bars)).collect::<Vec<_>>())
    }

    #[tool(description = "Make a new song from the sections (or bars) of this one, in any order: repeat the chorus, drop a verse, move the bridge. All tracks, notes, effects and curves move along. The song itself is kept.")]
    async fn arrange_song(&self, Parameters(a): Parameters<ArrangeArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let parts = ok!(a.parts.iter().map(|p| part(&song, p)).collect::<anyhow::Result<Vec<_>>>());
        let new = ok!(self.state.arrange(&song.id, ArrangeRequest { parts, title: a.title }).await);
        text(json!({"song_id": new.id, "title": new.title, "duration_secs": new.duration_secs,
            "sections": new.sections.iter().map(|s| format!("{}: bars {}-{}", s.name, s.bar + 1, s.bar + s.bars)).collect::<Vec<_>>()}))
    }

    #[tool(description = "Music that follows a video game: the song as layers that loop in perfect time, each level of intensity adding tracks (calm: pads and bass; danger: drums; boss: everything). Set which track belongs to which level, let the user hear a level in the app, and export the files.")]
    async fn game_layers(&self, Parameters(a): Parameters<GameArgs>) -> String {
        let mut song = ok!(self.song(&a.song_id).await);
        if a.levels.is_some() || a.names.is_some() {
            let mut game = song.game_mix();
            let mut asked = std::collections::BTreeSet::new();
            for (track, level) in a.levels.into_iter().flatten() {
                let track = ok!(self.any_track(&song, &Some(track)));
                game.levels.insert(track.clone(), level);
                asked.insert(track);
            }
            if let Some(names) = a.names {
                // Fewer levels than before: the tracks above come in at the last one, unless asked otherwise.
                let last = names.len() as u8;
                game.levels.iter_mut().filter(|(track, _)| !asked.contains(*track)).for_each(|(_, l)| *l = (*l).min(last));
                game.names = names;
            }
            let after = ok!(self.state.edit_song(&song.id, SongEdit { game: Some(game), ..Default::default() }).await);
            self.state.agent_changed(&song, &after, "game layers");
            song = after;
        }
        let range = match &a.part {
            Some(p) => Some(part_secs(&song, &ok!(part(&song, p)))),
            None => self.state.view().filter(|v| v.song_id.as_ref() == Some(&song.id)).and_then(|v| v.loop_range),
        };
        let mut out = json!({"levels": song.game_mix()});
        if let Some(level) = a.hear_level {
            let level = Some(level).filter(|l| *l > 0);
            let mut commands = vec![AppCommand::GameLevel { song_id: song.id.clone(), level }];
            if let (Some(_), Some(range)) = (&a.part, range) {
                commands.push(AppCommand::Loop { song_id: song.id.clone(), range: Some(range) });
            }
            let v = ok!(self.state.steer(commands, |v| v.game_level == level).await);
            out["hearing"] = json!(level.and_then(|l| song.game_mix().names.get(l as usize - 1).cloned()).unwrap_or("the song".into()));
            out["playing"] = json!(v.playing);
        }
        if let Some(dir) = a.export_to {
            let format = match a.format.as_deref() { None | Some("ogg") => ExportFormat::Ogg, Some("wav") => ExportFormat::Wav, Some("flac") => ExportFormat::Flac, Some("mp3") => ExportFormat::Mp3, Some(f) => return err(format!("unknown format {f:?}: use ogg, wav or flac")) };
            let last = (song.grid().at(song.duration_secs) / song.grid().per_bar as f64).floor() as i64;
            let (from, to) = range.unwrap_or((bar_secs(&song, 1), bar_secs(&song, last + 1)));
            let done = ok!(self.state.export_game(&song.id, GameExport { dest_dir: dir.into(), range: [from, to], format, name: None }).await);
            out["written"] = json!(done.written);
            if !done.notes.is_empty() {
                out["careful"] = json!(done.notes);
            }
        }
        text(out)
    }

    #[tool(description = "Add a sample for the drum machine: from an audio file, or cut out of a song (\"use that snare\"). Then use it with set_sound: {\"samples\": {\"snare\": name}}.")]
    async fn add_sample(&self, Parameters(a): Parameters<SampleArgs>) -> String {
        let mut new = NewSample { name: a.name, path: a.path.map(PathBuf::from), track: a.track, ..Default::default() };
        if new.path.is_none() {
            let song = ok!(self.song(&a.song_id).await);
            let looped = self.state.view().filter(|v| v.song_id.as_ref() == Some(&song.id)).and_then(|v| v.loop_range);
            new.range = match (a.from_secs, a.to_secs, looped) {
                (Some(from), Some(to), _) => Some([from, to]),
                (_, _, Some((from, to))) => Some([from, to]),
                _ => return err("which part? give from_secs and to_secs, or let the user set a loop"),
            };
            new.song_id = Some(song.id);
        }
        text(json!({"sample": ok!(self.state.add_sample(new).await)}))
    }

    #[tool(description = "Undo your last change (notes, sound, mix, title, tempo). What the user did since stays.")]
    async fn undo(&self, Parameters(a): Parameters<UndoArgs>) -> String {
        self.undo_redo(a, false).await
    }

    #[tool(description = "Make the last undone change again. With undo, lets the user compare before and after.")]
    async fn redo(&self, Parameters(a): Parameters<UndoArgs>) -> String {
        self.undo_redo(a, true).await
    }

    #[tool(description = "Correct a song's beat grid: move the bar lines, or set another tempo. Notes keep sounding when they did.")]
    async fn set_beat_grid(&self, Parameters(a): Parameters<GridArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let mut g = song.grid();
        g.first = g.secs(a.shift_beats.unwrap_or(0.0));
        g.bpm = a.bpm.unwrap_or(g.bpm);
        g.per_bar = a.beats_per_bar.unwrap_or(g.per_bar);
        let after = ok!(self.state.edit_song(&song.id, SongEdit { beats: Some(g), ..Default::default() }).await);
        self.state.agent_changed(&song, &after, "beat grid");
        text(json!({"beats": after.beats}))
    }

    #[tool(description = "Delete a song and its files for good. There is no undo: only when the user clearly asked for this song to be deleted.")]
    async fn delete_song(&self, Parameters(a): Parameters<DeleteSongArgs>) -> String {
        let song = ok!(self.state.song(&a.song_id).await.context("no such song"));
        if song.title != a.title {
            return err(format!("the title of that song is {:?}: nothing was deleted", song.title));
        }
        ok!(self.state.delete_song(&song.id).await);
        text(json!({"deleted": song.title}))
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
        let song = ok!(self.song(&a.song_id).await);
        queued(self.state.submit(JobSpec::Retake { song_id: song.id, from_secs: a.from_secs, seed: a.seed }).await)
    }

    #[tool(description = "Write down the notes of one stem of a split song as a new MIDI track, muted at first. Drums become kick, snare and hi-hat hits (hats under other hits are missed). Returns a job; poll get_job, then read the notes with get_midi_track.")]
    async fn extract_midi(&self, Parameters(a): Parameters<TrackArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        queued(self.state.submit(JobSpec::Transcribe { song_id: song.id, track: a.track }).await)
    }

    #[tool(description = "The notes of a MIDI track as [start_beat, duration_beats, pitch, velocity], or for drums as text patterns per bar, and the song's beat grid. Long tracks: ask for a range of beats.")]
    async fn get_midi_track(&self, Parameters(a): Parameters<GetMidiArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let m = ok!(self.midi(&song, &a.track));
        let range = a.from_beat.unwrap_or(f64::NEG_INFINITY)..a.to_beat.unwrap_or(f64::INFINITY);
        let rows: Vec<_> = m.notes.iter().filter(|n| range.contains(&n.start)).map(|n| json!([n.start, n.duration, n.pitch, n.velocity])).collect();
        let mut out = midi_summary(&song, &m.id);
        out["key"] = song.key().into();
        out["beats_in_song"] = json!(song.grid().at(song.duration_secs).floor());
        if m.drums {
            // Bar by bar, as write_beat takes it.
            let g = song.grid();
            let per_bar = g.per_bar as f64;
            let first = (a.from_beat.unwrap_or(0.0) / per_bar).floor().max(0.0) as i64;
            let last = (a.to_beat.unwrap_or(g.at(song.duration_secs)) / per_bar).ceil() as i64;
            let bars: serde_json::Map<String, serde_json::Value> = (first..last)
                .map(|b| (format!("bar {}", b + 1), json!(beat::to_text(&m.notes, b as f64 * per_bar, (b + 1) as f64 * per_bar))))
                .filter(|(_, v)| v.as_object().is_some_and(|o| !o.is_empty()))
                .collect();
            out["pattern"] = bars.into();
        } else {
            out["notes"] = rows.into();
        }
        out.to_string()
    }

    #[tool(description = "Compose a new MIDI track for a song: a bassline, counter-melody, pad, arpeggio, drum part… It plays in time with the song through the built-in synth or drum machine, and the user sees and hears it live. Read describe_song first for the chords and where things happen. For drums, write_beat is easier.")]
    async fn create_midi_track(&self, Parameters(a): Parameters<CreateMidiArgs>) -> String {
        let notes = match notes(a.notes) { Ok(n) => n, Err(e) => return err(e) };
        let mut edit = MidiEdit { name: Some(a.name), drums: a.drums, notes: Some(notes), ..Default::default() };
        if let Some(sound) = &a.sound
            && let Err(e) = preset(&mut edit, a.drums == Some(true), sound)
        {
            return err(e);
        }
        let song = ok!(self.song(&a.song_id).await);
        let what = format!("new track {}", edit.name.as_deref().unwrap_or_default());
        text(ok!(self.write(&song, None, edit, what).await))
    }

    #[tool(description = "Change a MIDI track: rewrite all or some bars, transpose, rename. Use set_sound for its sound and set_mix for its volume.")]
    async fn edit_midi_track(&self, Parameters(a): Parameters<EditMidiArgs>) -> String {
        let notes = match a.notes.map(notes).transpose() { Ok(n) => n, Err(e) => return err(e) };
        let range = (a.from_beat.is_some() || a.to_beat.is_some()).then(|| [a.from_beat.unwrap_or(f64::MIN), a.to_beat.unwrap_or(f64::MAX)]);
        let edit = MidiEdit { name: a.name, notes, range, transpose: a.transpose, ..Default::default() };
        let song = ok!(self.song(&a.song_id).await);
        let m = ok!(self.midi(&song, &a.track));
        text(ok!(self.write(&song, Some(&m.id), edit, format!("notes of {}", m.name)).await))
    }

    #[tool(description = "The built-in synth, drum machine and effects: every parameter with its range and meaning, and the presets.")]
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
                "samples (instead of a piece: {\"samples\": {\"snare\": name}}, \"\" = built-in again; add_sample makes more)": studio_synth::samples::list(),
            },
            "effects (any track, set_effects)": {
                "presets": names(Fx::presets().iter().map(|p| p.0).collect()),
                "params [name, min, max, meaning]": table(Fx::PARAMS),
            },
        })
        .to_string()
    }

    #[tool(description = "Design the sound of a MIDI track: pick a preset and/or change parameters of the built-in synth or drum machine (see list_sounds). The user hears it at once. Returns the full sound.")]
    async fn set_sound(&self, Parameters(a): Parameters<SoundArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let m = ok!(self.midi(&song, &a.track));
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
        text(ok!(self.write(&song, Some(&m.id), edit, format!("sound of {}", m.name)).await))
    }

    #[tool(description = "Remove a MIDI track (name or id) from a song.")]
    async fn delete_midi_track(&self, Parameters(a): Parameters<TrackArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let m = ok!(self.midi(&song, &Some(a.track.clone())));
        let after = ok!(self.state.delete_midi(&song.id, &m.id).await);
        self.state.agent_changed(&song, &after, &format!("removed {}", m.name));
        text(json!({"deleted": m.name}))
    }

    #[tool(description = "Split an existing song into tracks (vocals, drums, bass, guitar, piano, other). Returns a job; poll get_job.")]
    async fn split_tracks(&self, Parameters(a): Parameters<SongArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        queued(self.state.submit(JobSpec::Split { song_id: song.id }).await)
    }

    #[tool(description = "Status of a job: status (queued/running/done/failed/cancelled), stage, progress 0-1, error, split_job_id (after generate_music with then_split), and the song (with file paths) once known.")]
    async fn get_job(&self, Parameters(a): Parameters<JobArgs>) -> String {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(a.wait_secs.unwrap_or(0).min(50));
        while std::time::Instant::now() < end && self.state.job(&a.id).is_some_and(|j| matches!(j.status, JobStatus::Queued | JobStatus::Running)) {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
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
            Some("ogg") => ExportFormat::Ogg,
            Some(f) => return err(format!("unknown format {f:?}: use flac, mp3, ogg or wav")),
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
            mix: a.mix.unwrap_or(a.tracks.as_ref().is_none_or(|t| t.is_empty())),
            original: a.original,
            tracks: a.tracks,
            name: a.name,
        };
        let song = ok!(self.song(&a.song_id).await);
        match self.state.export(&song.id, req).await {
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
        let before = ok!(self.song(&a.song_id).await);
        // First, so that a wrong name changes nothing.
        let track = match self.any_track(&before, &a.track) {
            Ok(t) => t,
            Err(_) if a.reset_all && a.track.is_none() => before.layers()[0].name.clone(),
            Err(e) => return problem(e),
        };
        if a.reset_all {
            // MIDI tracks that are muted stay so: they double a stem.
            let mix = before.layers().into_iter().map(|l| {
                let mute = l.mix.mute && before.midi.iter().any(|m| m.name == l.name);
                (l.name, TrackMix { mute, ..Default::default() })
            });
            let edit = SongEdit { mix: Some(mix.collect()), ..Default::default() };
            ok!(self.state.edit_song(&before.id, edit).await);
        }
        let after = ok!(self.state.edit_track_mix(&before.id, &track, change).await);
        self.state.agent_changed(&before, &after, &if a.reset_all { "mix".into() } else { format!("mix of {track}") });
        text(after.mixes().iter().map(|(name, mix)| json!({"name": name, "mix": short(json!(mix))})).collect::<Vec<_>>())
    }

    #[tool(description = "Rename a song.")]
    async fn rename_song(&self, Parameters(a): Parameters<RenameArgs>) -> String {
        let song = ok!(self.song(&a.song_id).await);
        let after = ok!(self.state.edit_song(&song.id, SongEdit { title: Some(a.title), ..Default::default() }).await);
        self.state.agent_changed(&song, &after, "title");
        text(json!({"song_id": after.id, "title": after.title}))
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

/// `stopping`: ends the event streams of connected clients, which would otherwise keep the server from stopping.
pub fn routes(state: Shared, stopping: studio_engine::CancellationToken) -> axum::Router<Shared> {
    let service: StreamableHttpService<StudioMcp, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(StudioMcp::new(state.clone())),
        Default::default(),
        StreamableHttpServerConfig::default().with_cancellation_token(stopping),
    );
    axum::Router::new().route_service("/mcp", service)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Calls a tool of a server that has this one song. The answer, and the song after it.
    async fn call<F: Future<Output = String>>(song: Song, tool: impl FnOnce(StudioMcp) -> F) -> (String, Song, Shared) {
        let (state, _) = crate::tests::server();
        let id = song.id.clone();
        *state.songs.write().await = vec![song];
        let said = tool(StudioMcp::new(state.clone())).await;
        let after = state.song(&id).await.unwrap();
        (said, after, state)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_wrong_track_name_does_not_reset_the_mix() {
        let mut song = crate::tests::song_on_disk("mcp-mix");
        song.tracks[0].mix.volume = 0.5;
        let reset = |track: &str| Parameters(MixArgs { song_id: Some("mcp-mix".into()), track: Some(track.into()), reset_all: true, ..Default::default() });
        let (said, after, state) = call(song.clone(), async |t: StudioMcp| t.set_mix(reset("nope")).await).await;
        assert!(said.contains("no track") && after.tracks[0].mix.volume == 0.5, "{said}");
        assert!(state.undo(None, false).await.is_err(), "nothing was changed");
        let (_, after, _) = call(song, async |t: StudioMcp| t.set_mix(reset("bass")).await).await;
        assert_eq!(after.tracks[0].mix, TrackMix::default());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn game_levels_can_become_fewer() {
        let names = |n: &[&str]| Some(n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let mut song = crate::tests::song_on_disk("mcp-game");
        song.tracks[0].name = "vocals".into();
        song.game = Some(GameMix { names: names(&["a", "b", "c"]).unwrap(), levels: [("vocals".to_string(), 3)].into() });
        let args = GameArgs { song_id: Some("mcp-game".into()), names: names(&["calm", "wild"]), levels: Some([("bass".to_string(), 1)].into()), ..Default::default() };
        let (said, after, _) = call(song, async |t: StudioMcp| t.game_layers(Parameters(args)).await).await;
        assert_eq!((after.game_mix().levels["vocals"], after.game_mix().levels["bass"]), (2, 1), "{said}");
    }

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
