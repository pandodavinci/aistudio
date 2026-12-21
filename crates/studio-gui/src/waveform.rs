//! WAV loading + min/max peak buckets (done off the UI thread).
use std::path::Path;
use std::sync::Arc;

pub struct Loaded {
    /// Interleaved stereo f32 @ 48 kHz.
    pub data: Arc<Vec<f32>>,
    /// (min, max) per bucket, -1..1.
    pub peaks: Arc<Vec<(f32, f32)>>,
}

pub const BUCKETS: usize = 1600;

pub fn load(path: &Path, buckets: usize) -> Result<Loaded, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = r.spec();
    let ch = spec.channels as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * scale).collect()
        }
    };
    let frames = raw.len() / ch.max(1);
    let mut data = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let l = raw[f * ch];
        let rr = if ch > 1 { raw[f * ch + 1] } else { l };
        data.push(l);
        data.push(rr);
    }
    let mut peaks = vec![(0f32, 0f32); buckets];
    for (b, p) in peaks.iter_mut().enumerate() {
        let a = b * frames / buckets;
        let z = ((b + 1) * frames / buckets).max(a + 1).min(frames);
        let (mut lo, mut hi) = (0f32, 0f32);
        for f in a..z {
            let m = (data[2 * f] + data[2 * f + 1]) * 0.5;
            lo = lo.min(m);
            hi = hi.max(m);
        }
        *p = (lo, hi);
    }
    Ok(Loaded { data: Arc::new(data), peaks: Arc::new(peaks) })
}
