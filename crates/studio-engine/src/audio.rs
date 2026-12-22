//! The engine's raw audio, from and to ours.

use anyhow::{Context, Result, anyhow};
use std::io::{BufWriter, Write};
use std::path::Path;
use studio_synth::file;

/// The engine continues a song from its raw interleaved stereo f32.
pub fn to_f32(song: &Path, raw: &Path) -> Result<()> {
    let samples = file::read_stereo(song).map_err(|e| anyhow!(e))?;
    let mut out = BufWriter::new(std::fs::File::create(raw).with_context(|| raw.display().to_string())?);
    for s in samples {
        out.write_all(&(s as f32 / i16::MAX as f32).to_le_bytes())?;
    }
    Ok(out.flush()?)
}

/// The reverse: write the engine's audio as a song file. Returns the duration in seconds.
pub fn from_f32(raw: &Path, song: &Path) -> Result<f64> {
    let bytes = std::fs::read(raw).with_context(|| raw.display().to_string())?;
    let samples: Vec<i16> = bytes.chunks_exact(4).map(|b| (f32::from_le_bytes([b[0], b[1], b[2], b[3]]).clamp(-1.0, 1.0) * i16::MAX as f32) as i16).collect();
    file::write(song, &samples).map_err(|e| anyhow!(e))?;
    Ok(samples.len() as f64 / 2.0 / studio_core::SAMPLE_RATE as f64)
}
