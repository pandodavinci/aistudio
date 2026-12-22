//! Adds samples for the drum machine: from any audio file, or cut out of a track.

use anyhow::{Context, Result, bail};
use std::path::Path;
use studio_core::{SAMPLE_RATE, paths, slug};
use studio_synth::samples::MAX_SECS;

use crate::listen::{self, Audio};

/// Cut to where the sound starts and ends, at full level, with soft edges.
fn trim(audio: &mut Vec<[f32; 2]>) -> Result<()> {
    let loud = |f: &[f32; 2]| f[0].abs().max(f[1].abs());
    let peak = audio.iter().map(loud).fold(0.0, f32::max);
    if peak < 0.003 {
        bail!("there is nothing to hear in it");
    }
    let start = audio.iter().position(|f| loud(f) > peak * 0.03).unwrap_or(0).saturating_sub(48);
    let end = audio.iter().rposition(|f| loud(f) > peak * 0.004).unwrap_or(audio.len() - 1) + 1;
    *audio = audio[start..end].to_vec();
    audio.truncate((MAX_SECS * SAMPLE_RATE as f64) as usize);
    let n = audio.len();
    let edge = 240.min(n / 4).max(1);
    for (i, f) in audio.iter_mut().enumerate() {
        // In within a millisecond, out within five.
        let fade = (i as f32 / 48.0).min(1.0) * ((n - i) as f32 / edge as f32).min(1.0);
        *f = f.map(|x| x / peak * 0.9 * fade);
    }
    Ok(())
}

fn save(name: &str, mut audio: Vec<[f32; 2]>) -> Result<String> {
    trim(&mut audio)?;
    let name = slug(name);
    std::fs::create_dir_all(paths::samples_dir())?;
    let path = paths::samples_dir().join(format!("{name}.wav"));
    let spec = hound::WavSpec { channels: 2, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&path, spec).with_context(|| path.display().to_string())?;
    for s in audio.iter().flatten() {
        w.write_sample((s * 32767.0) as i16)?;
    }
    w.finalize()?;
    Ok(name)
}

/// Any audio file. Returns the name it got.
pub async fn add_file(file: &Path, name: &str) -> Result<String> {
    let dir = std::env::temp_dir().join(format!("studio-sample-{}", uuid::Uuid::new_v4().simple()));
    let made = async {
        let made = crate::stems::convert(file, &dir, Box::new(|_, _| {})).await?;
        let audio = listen::load(&made.source)?;
        save(name, audio.frames)
    };
    let res = made.await;
    let _ = std::fs::remove_dir_all(&dir);
    res
}

/// From a track, between two moments in seconds.
pub fn add_cut(track: &Path, from: f64, to: f64, name: &str) -> Result<String> {
    if !(to > from && to - from <= MAX_SECS + 0.001) {
        bail!("a sample is up to {MAX_SECS} s long");
    }
    let Audio { frames, rate } = listen::load(track)?;
    let at = |s: f64| ((s.max(0.0) * rate as f64) as usize).min(frames.len());
    save(name, frames[at(from)..at(to)].to_vec())
}
