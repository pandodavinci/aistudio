//! Beat grid of a song: a constant tempo, measured from the audio.
//!
//! The tempo a model plans is up to 2 % off what it plays: useless for a grid (several beats by
//! the end of a song), but a good hint. What it plays is steady, so one spectrum of the whole
//! song's onsets gives the tempo to a few hundredths of a BPM.

use anyhow::{Context, Result};
use rustfft::{FftPlanner, num_complex::Complex32};
use std::path::Path;
use studio_core::Beats;

/// Onset strengths per second.
const FPS: f32 = 100.0;
const WINDOW: usize = 1024;
/// An attack shows in the frame whose window it has just entered, about this long before the centre.
const LATENCY: f64 = 0.010;
/// How far the tempo's peak must stand out of the spectrum around it. Noise reaches ~4.
const MIN_CONTRAST: f32 = 6.0;

/// None when there is no steady beat to find. `hint`: the planned tempo.
pub fn measure(wav: &Path, hint: Option<f64>, per_bar: u32) -> Result<Option<Beats>> {
    let mut reader = hound::WavReader::open(wav).with_context(|| wav.display().to_string())?;
    let spec = reader.spec();
    // Mono at half the rate: beats need no treble.
    let step = 2 * spec.channels as usize;
    let mut mono = Vec::with_capacity(reader.len() as usize / step);
    let mut sum = 0.0;
    for (i, s) in reader.samples::<i16>().enumerate() {
        sum += s? as f32 / 32768.0;
        if (i + 1) % step == 0 {
            mono.push(sum / step as f32);
            sum = 0.0;
        }
    }
    Ok(grid(&mono, spec.sample_rate as f32 / 2.0, hint, per_bar.max(1)))
}

/// Per frame: how much louder the spectrum got, over all bands and in the bass only.
fn onsets(mono: &[f32], rate: f32) -> (Vec<f32>, Vec<f32>) {
    let hop = (rate / FPS) as usize;
    let fft = FftPlanner::new().plan_fft_forward(WINDOW);
    let shape: Vec<f32> = (0..WINDOW).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos()).collect();
    let bass = (150.0 * WINDOW as f32 / rate) as usize;
    let mut before = vec![0.0f32; WINDOW / 2];
    let mut buf = vec![Complex32::default(); WINDOW];
    let (mut all, mut low) = (Vec::new(), Vec::new());
    for frame in 0..mono.len() / hop {
        // Centred on the frame's time.
        for (i, b) in buf.iter_mut().enumerate() {
            let at = (frame * hop + i).checked_sub(WINDOW / 2);
            *b = Complex32::new(at.and_then(|a| mono.get(a)).copied().unwrap_or(0.0) * shape[i], 0.0);
        }
        fft.process(&mut buf);
        let (mut rise, mut rise_low) = (0.0, 0.0);
        for (k, old) in before.iter_mut().enumerate() {
            let level = (1.0 + 100.0 * buf[k].norm()).ln();
            let up = (level - *old).max(0.0);
            rise += up;
            if k <= bass {
                rise_low += up;
            }
            *old = level;
        }
        all.push(rise);
        low.push(rise_low);
    }
    (all, low)
}

fn grid(mono: &[f32], rate: f32, hint: Option<f64>, per_bar: u32) -> Option<Beats> {
    let (env, low) = onsets(mono, rate);
    if env.len() < (8.0 * FPS) as usize {
        return None;
    }
    let mean = env.iter().sum::<f32>() / env.len() as f32;
    // One long spectrum of the onsets: every tempo at once, 0.02 BPM apart or finer.
    let size = (env.len() * 4).next_power_of_two().max(1 << 19);
    let mut z: Vec<Complex32> = env.iter().map(|e| Complex32::new(e - mean, 0.0)).collect();
    z.resize(size, Complex32::default());
    FftPlanner::new().plan_fft_forward(size).process(&mut z);
    let bin = |bpm: f64| (bpm / 60.0 / FPS as f64 * size as f64).round() as usize;
    let (from, to) = match hint {
        Some(b) => (bin(b * 0.94), bin(b * 1.06)),
        None => (bin(60.0), bin(180.0)),
    };
    let score = |k: usize| {
        let bpm = k as f64 * 60.0 * FPS as f64 / size as f64;
        // Without a hint, double and half tempo fit as well: prefer the usual range.
        let prior = if hint.is_some() { 1.0 } else { (-0.5 * ((bpm / 110.0).log2() / 0.5).powi(2)).exp() as f32 };
        (z[k].norm() + 0.5 * z[2 * k].norm()) * prior
    };
    let best = (from..=to).max_by(|a, b| score(*a).total_cmp(&score(*b)))?;
    let mut around: Vec<f32> = (bin(50.0)..bin(200.0)).step_by(8).map(|k| z[k].norm() + 0.5 * z[2 * k].norm()).collect();
    around.sort_by(f32::total_cmp);
    let contrast = (z[best].norm() + 0.5 * z[2 * best].norm()) / around[around.len() / 2].max(1e-9);
    tracing::debug!("beats: contrast {contrast:.1}");
    if contrast < MIN_CONTRAST {
        return None;
    }
    let period = size as f64 / best as f64; // frames per beat

    // Where in the beat: the strongest point of the folded onsets, near the spectrum's phase.
    const BINS: usize = 64;
    let mut folded = [0.0f32; BINS];
    for (i, e) in env.iter().enumerate() {
        folded[((i as f64 / period).fract() * BINS as f64) as usize % BINS] += e;
    }
    let phase = (-z[best].arg() as f64 / std::f64::consts::TAU).rem_euclid(1.0);
    let smooth = |i: i64| (-1..=1).map(|d| folded[(i + d).rem_euclid(BINS as i64) as usize]).sum::<f32>();
    let centre = (phase * BINS as f64) as i64;
    let at = (centre - BINS as i64 / 6..=centre + BINS as i64 / 6).max_by(|a, b| smooth(*a).total_cmp(&smooth(*b)))?;
    let offset = ((at as f64 + 0.5) / BINS as f64).rem_euclid(1.0) * period;

    // Which beat starts the bar: where the bass comes in most.
    let mut weight = vec![0.0f32; per_bar as usize];
    for beat in 0..((env.len() as f64 - offset) / period) as usize {
        let i = (offset + beat as f64 * period).round() as usize;
        let near = |v: &[f32]| v[i.saturating_sub(3)..(i + 4).min(v.len())].iter().fold(0.0f32, |m, x| m.max(*x));
        weight[beat % per_bar as usize] += near(&low) * 3.0 + near(&env) * 0.2;
    }
    let bar = (0..weight.len()).max_by(|a, b| weight[*a].total_cmp(&weight[*b]))?;
    let bpm = 60.0 * FPS as f64 / period;
    let bar_secs = per_bar as f64 * 60.0 / bpm;
    let first = ((offset + bar as f64 * period) / FPS as f64 + LATENCY).rem_euclid(bar_secs);
    Some(Beats { bpm: (bpm * 1000.0).round() / 1000.0, first: (first * 1000.0).round() / 1000.0, per_bar })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 24_000.0;

    /// Hats on every beat and a kick on each bar line, over a little noise.
    fn song(bpm: f64, first: f64, secs: f64) -> Vec<f32> {
        let mut seed = 1u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) as f32 / 32768.0 - 1.0
        };
        let mut out: Vec<f32> = (0..(secs * RATE as f64) as usize).map(|_| noise() * 0.003).collect();
        for beat in 0.. {
            let start = ((first + beat as f64 * 60.0 / bpm) * RATE as f64) as usize;
            if start >= out.len() {
                return out;
            }
            let kick = beat % 4 == 0;
            for i in 0..2400.min(out.len() - start) {
                let t = i as f32 / RATE;
                out[start + i] += noise() * 0.3 * (-t * 80.0).exp();
                if kick {
                    out[start + i] += 0.8 * (std::f32::consts::TAU * 60.0 * t).sin() * (-t * 20.0).exp();
                }
            }
        }
        unreachable!()
    }

    #[test]
    fn finds_tempo_beat_and_bar() {
        for (bpm, first, hint) in [(84.03, 1.0, Some(83.0)), (91.9, 0.2, Some(91.0)), (121.0, 0.0, None), (100.0, 1.7, None)] {
            let g = grid(&song(bpm, first, 120.0), RATE, hint, 4).unwrap();
            assert!((g.bpm - bpm).abs() < 0.05, "{g:?} for {bpm}");
            let bar = 240.0 / bpm;
            let off = (g.first - first + bar / 2.0).rem_euclid(bar) - bar / 2.0;
            assert!(off.abs() < 0.015, "{g:?} for {bpm}, {first}: off by {off}");
            // Still on the beat at the end.
            let last = first + ((115.0 - first) * bpm / 60.0).round() * 60.0 / bpm;
            let drift = (g.secs(g.at(last).round()) - last) * 1000.0;
            assert!(drift.abs() < 20.0, "{g:?} for {bpm}: {drift:.0} ms off at the end");
        }
    }

    #[test]
    fn no_grid_without_a_beat() {
        let noise: Vec<f32> = song(100.0, 1000.0, 60.0);
        assert_eq!(grid(&noise, RATE, None, 4), None);
        let drone: Vec<f32> = (0..RATE as usize * 30).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        assert_eq!(grid(&drone, RATE, Some(100.0), 4), None);
        assert_eq!(grid(&[], RATE, None, 4), None);
    }
}
