//! Puts parts of a recording in a new order.

use anyhow::{Context, Result, bail};
use std::path::Path;

/// Over a cut the sound of before fades into that of after, in this many seconds.
const JOIN: f64 = 0.012;

/// Write the parts of `src`, [from, to) in frames, one after the other. The length is exactly theirs, so
/// tracks cut the same way stay together.
pub fn cut(src: &Path, dst: &Path, parts: &[(usize, usize)]) -> Result<()> {
    let mut r = hound::WavReader::open(src).with_context(|| src.display().to_string())?;
    let spec = r.spec();
    if spec.channels != 2 || spec.bits_per_sample != 16 {
        bail!("{} is not a 16-bit stereo file", src.display());
    }
    let samples: Vec<i16> = r.samples::<i16>().collect::<Result<_, _>>()?;
    let frame = |i: usize| [samples.get(2 * i).copied().unwrap_or(0), samples.get(2 * i + 1).copied().unwrap_or(0)];
    let join = (JOIN * spec.sample_rate as f64) as usize;
    let mut w = hound::WavWriter::create(dst, spec).with_context(|| dst.display().to_string())?;
    let mut before: Option<usize> = None;
    for &(from, to) in parts {
        for i in from..to {
            let mut f = frame(i);
            // What would have come next in the part before goes on for a moment.
            if let Some(end) = before.filter(|e| *e != from && i - from < join) {
                let t = (i - from) as f32 / join as f32;
                let old = frame(end + i - from);
                f = std::array::from_fn(|c| (old[c] as f32 * (1.0 - t) + f[c] as f32 * t).round() as i16);
            }
            w.write_sample(f[0])?;
            w.write_sample(f[1])?;
        }
        before = Some(to);
    }
    Ok(w.finalize()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_join_without_a_click() {
        let dir = std::env::temp_dir().join(format!("studio-arrange-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let spec = hound::WavSpec { channels: 2, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(dir.join("a.wav"), spec).unwrap();
        (0..30_000).for_each(|i| (0..2).for_each(|_| w.write_sample(i as i16).unwrap()));
        w.finalize().unwrap();
        let read = |parts: &[(usize, usize)]| {
            cut(&dir.join("a.wav"), &dir.join("b.wav"), parts).unwrap();
            hound::WavReader::open(dir.join("b.wav")).unwrap().into_samples::<i16>().map(Result::unwrap).step_by(2).collect::<Vec<_>>()
        };
        let out = read(&[(20_000, 25_000), (0, 5_000), (5_000, 6_000)]);
        assert_eq!((out.len(), out[0], out[4_999], out[10_999]), (11_000, 20_000, 24_999, 5_999));
        assert!(out.windows(2).all(|w| (w[1] as i32 - w[0] as i32).abs() < 50), "no step at the cut");
        assert_eq!(out[10_000 - 1..10_002], [4_999, 5_000, 5_001], "parts that follow each other are not touched");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
