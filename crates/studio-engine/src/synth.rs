//! Plays a MIDI track into its WAV: with the built-in synth and drum machine (`studio-synth`), or
//! with a General MIDI SoundFont if the track asks for one and this machine has it.

use anyhow::{Context, Result};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use studio_core::{Beats, MidiTrack, Patch, SAMPLE_RATE, paths};
use studio_synth::Played;

/// STUDIO_SOUNDFONT, else the largest `.sf2` in the data folder, else in the system's folders.
pub fn soundfont() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("STUDIO_SOUNDFONT") {
        return Some(p.into()).filter(|p: &PathBuf| p.is_file());
    }
    let mut dirs = vec![paths::soundfonts_dir()];
    if cfg!(unix) {
        dirs.extend(["/usr/share/sounds/sf2", "/usr/share/soundfonts"].map(PathBuf::from));
    }
    dirs.iter().find_map(|dir| {
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        files
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sf2")))
            .max_by_key(|p| std::fs::metadata(p).map_or(0, |m| m.len()))
    })
}

fn load() -> Result<Arc<SoundFont>> {
    static LOADED: Mutex<Option<(PathBuf, Arc<SoundFont>)>> = Mutex::new(None);
    let path = soundfont().context("no SoundFont")?;
    let mut loaded = LOADED.lock().unwrap();
    if let Some((from, font)) = &*loaded
        && *from == path
    {
        return Ok(font.clone());
    }
    let mut file = std::io::BufReader::new(std::fs::File::open(&path).with_context(|| path.display().to_string())?);
    let font = Arc::new(SoundFont::new(&mut file).with_context(|| format!("read {}", path.display()))?);
    tracing::info!("SoundFont: {}", path.display());
    *loaded = Some((path, font.clone()));
    Ok(font)
}

/// Play `track` into a WAV of `secs` seconds, placed on the song's grid.
pub fn render(track: &MidiTrack, grid: &Beats, secs: f64, wav: &Path) -> Result<()> {
    let sampled = if track.drums { track.kit.is_none() } else { track.synth.is_none() } && soundfont().is_some();
    let audio = if sampled { sampled_audio(track, grid, secs)? } else { built_in(track, grid, secs) };
    let spec = hound::WavSpec { channels: 2, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut out = hound::WavWriter::create(wav, spec).with_context(|| wav.display().to_string())?;
    for s in audio.iter().flatten() {
        out.write_sample((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)?;
    }
    Ok(out.finalize()?)
}

fn built_in(track: &MidiTrack, grid: &Beats, secs: f64) -> Vec<[f32; 2]> {
    let notes: Vec<Played> = track
        .notes
        .iter()
        .map(|n| Played { start: grid.secs(n.start), end: grid.secs(n.start + n.duration), pitch: n.pitch, velocity: n.velocity })
        .collect();
    if track.drums {
        let kit = track.kit.clone().unwrap_or_default();
        studio_synth::drums(&notes, &kit, &studio_synth::samples::bank(&kit), secs)
    } else {
        let patch = track.synth.clone().unwrap_or_else(|| Patch::for_program(track.program));
        studio_synth::synth(&notes, &patch, 60.0 / grid.bpm, secs)
    }
}

fn sampled_audio(track: &MidiTrack, grid: &Beats, secs: f64) -> Result<Vec<[f32; 2]>> {
    let mut synth = Synthesizer::new(&load()?, &SynthesizerSettings::new(SAMPLE_RATE as i32)).context("synth")?;
    // About as loud as a separated stem.
    synth.set_master_volume(1.0);
    let channel = if track.drums { 9 } else { 0 };
    synth.process_midi_message(channel, 0xC0, if track.drums { 0 } else { track.program as i32 }, 0);

    let total = (secs * SAMPLE_RATE as f64).round() as usize;
    let at = |beat: f64| ((grid.secs(beat).max(0.0) * SAMPLE_RATE as f64) as usize).min(total);
    // (time, on, pitch, velocity); at the same time, offs come first so repeated notes sound.
    let mut events: Vec<(usize, bool, i32, i32)> = Vec::with_capacity(track.notes.len() * 2);
    for n in &track.notes {
        let (from, to) = (at(n.start), at(n.start + n.duration));
        if to > from {
            events.push((from, true, n.pitch as i32, n.velocity as i32));
            events.push((to, false, n.pitch as i32, 0));
        }
    }
    events.sort();
    let (mut left, mut right) = (vec![0.0f32; total], vec![0.0f32; total]);
    let mut done = 0;
    for (time, on, pitch, velocity) in events {
        synth.render(&mut left[done..time], &mut right[done..time]);
        done = time;
        if on { synth.note_on(channel, pitch, velocity) } else { synth.note_off(channel, pitch) }
    }
    synth.render(&mut left[done..], &mut right[done..]);

    Ok(left.into_iter().zip(right).map(|(l, r)| [l, r]).collect())
}
