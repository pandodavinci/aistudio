//! Audio file helpers.

use anyhow::{Context, Result};
use std::io::{BufReader, Read};
use std::path::Path;

/// Convert the engine's raw interleaved stereo f32 to a 16-bit 48 kHz WAV.
/// Returns the duration in seconds.
pub fn f32_to_wav(raw: &Path, wav: &Path) -> Result<f64> {
    let mut reader = BufReader::new(std::fs::File::open(raw).with_context(|| raw.display().to_string())?);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: studio_core::SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(wav, spec)?;
    let mut buf = [0u8; 4];
    let mut samples: u64 = 0;
    while reader.read_exact(&mut buf).is_ok() {
        let s = f32::from_le_bytes(buf).clamp(-1.0, 1.0);
        writer.write_sample((s * i16::MAX as f32) as i16)?;
        samples += 1;
    }
    writer.finalize()?;
    Ok(samples as f64 / 2.0 / studio_core::SAMPLE_RATE as f64)
}
