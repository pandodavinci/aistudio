//! Audio loading + min/max peak buckets (done off the UI thread).
use std::path::Path;
use std::sync::Arc;

pub struct Loaded {
    /// Interleaved stereo @ 48 kHz. 16-bit like the files: a split song is 7 of these in memory.
    pub data: Arc<Vec<i16>>,
    /// (min, max) per bucket, -1..1.
    pub peaks: Arc<Vec<(f32, f32)>>,
}

pub const BUCKETS: usize = 1600;

/// Decodes straight into the final buffer: no second copy while loading.
pub fn load(path: &Path, buckets: usize) -> Result<Loaded, String> {
    let data = match studio_synth::file::read(path)? {
        (samples, 2, _) => samples,
        (samples, ch, _) => stereo(samples, ch.max(1) as usize),
    };
    let frames = data.len() / 2;
    let mut peaks = vec![(0f32, 0f32); buckets];
    for (b, p) in peaks.iter_mut().enumerate() {
        let a = b * frames / buckets;
        let z = ((b + 1) * frames / buckets).max(a + 1).min(frames);
        let (mut lo, mut hi) = (0f32, 0f32);
        for f in a..z {
            let m = (data[2 * f] as f32 + data[2 * f + 1] as f32) * 0.5 / 32768.0;
            lo = lo.min(m);
            hi = hi.max(m);
        }
        *p = (lo, hi);
    }
    Ok(Loaded { data: Arc::new(data), peaks: Arc::new(peaks) })
}

/// The first two channels of each frame; mono is doubled.
fn stereo(samples: Vec<i16>, ch: usize) -> Vec<i16> {
    let mut data = Vec::with_capacity(samples.len() / ch * 2);
    for f in samples.chunks_exact(ch) {
        data.extend([f[0], f[1.min(ch - 1)]]);
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_mono_and_stereo_without_spare_memory() {
        for ch in [1u16, 2] {
            let path = std::env::temp_dir().join(format!("studio-wave-{}-{ch}.wav", std::process::id()));
            let spec = hound::WavSpec { channels: ch, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(&path, spec).unwrap();
            for i in 0..1000 * ch as i32 { w.write_sample(if i < 500 { 16384i16 } else { -8192 }).unwrap(); }
            w.finalize().unwrap();
            let ld = load(&path, 10).unwrap();
            std::fs::remove_file(&path).unwrap();
            assert_eq!((ld.data.len(), ld.data.capacity()), (2000, 2000));
            assert_eq!(ld.peaks[0], (0.0, 0.5));
            assert_eq!(ld.peaks[9], (-0.25, 0.0));
        }
    }
}
