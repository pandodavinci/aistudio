//! Drum stem → hits: kick, snare, closed and open hi-hat.
//!
//! Each piece rises suddenly in its own part of the spectrum: the kick at the bottom, the snare in the
//! body *and* the noise above it, hats only at the top. A hit is a rise that is large for this song.

use anyhow::{Context, Result};
use rustfft::{FftPlanner, num_complex::Complex32};
use std::path::Path;
use studio_core::Beats;

use crate::transcribe::HeardNote;

const WINDOW: usize = 1024;
const HOP: usize = 256;
/// Hz: kick, snare body, snare noise, hats.
const BANDS: [(f32, f32); 4] = [(35.0, 110.0), (150.0, 420.0), (1800.0, 5500.0), (7500.0, 15000.0)];

struct Bands {
    /// Level of each band per frame, and how much it rose over the last frames.
    level: Vec<[f32; 4]>,
    rise: Vec<[f32; 4]>,
    frame_secs: f64,
}

fn bands(mono: &[f32], rate: f32) -> Bands {
    let fft = FftPlanner::new().plan_fft_forward(WINDOW);
    let shape: Vec<f32> = (0..WINDOW).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos()).collect();
    let bin = |hz: f32| ((hz * WINDOW as f32 / rate).round() as usize).clamp(1, WINDOW / 2 - 1);
    let ranges = BANDS.map(|(a, b)| bin(a)..bin(b) + 1);
    let mut buf = vec![Complex32::default(); WINDOW];
    let mut level = Vec::with_capacity(mono.len() / HOP + 1);
    for frame in 0..mono.len() / HOP {
        for (i, b) in buf.iter_mut().enumerate() {
            let at = (frame * HOP + i).checked_sub(WINDOW / 2);
            *b = Complex32::new(at.and_then(|a| mono.get(a)).copied().unwrap_or(0.0) * shape[i], 0.0);
        }
        fft.process(&mut buf);
        level.push(ranges.clone().map(|r| (buf[r.clone()].iter().map(|c| c.norm_sqr()).sum::<f32>()).sqrt()));
    }
    let mut rise = vec![[0.0; 4]; level.len()];
    for f in 0..level.len() {
        for b in 0..4 {
            // Against the quietest of the frames just before: a decaying hit does not hide the next.
            let before = (1..=4).filter_map(|d| f.checked_sub(d)).map(|p| level[p][b]).fold(f32::INFINITY, f32::min);
            rise[f][b] = if before.is_finite() { (level[f][b] - before).max(0.0) } else { level[f][b] };
        }
    }
    Bands { level, rise, frame_secs: HOP as f64 / rate as f64 }
}

/// What a clear hit reaches in this band: the 90th percentile of its peaks.
fn clear_hit(rise: &[[f32; 4]], band: usize, leave_out: &[bool]) -> f32 {
    let mut peaks: Vec<f32> = (2..rise.len().saturating_sub(2)).filter(|f| (f - 2..=f + 2).all(|g| rise[g][band] <= rise[*f][band])).filter(|f| !leave_out.get(*f).copied().unwrap_or(false)).map(|f| rise[f][band]).filter(|r| *r > 0.0).collect();
    peaks.sort_by(f32::total_cmp);
    // Most peaks are ripple; the hits are at the top.
    let top: Vec<f32> = peaks.iter().rev().take_while(|p| **p > peaks.last().unwrap() * 0.12).copied().collect();
    top.get(top.len() / 4).copied().unwrap_or(0.0)
}

pub fn find(wav: &Path) -> Result<Vec<HeardNote>> {
    let mut reader = hound::WavReader::open(wav).with_context(|| wav.display().to_string())?;
    let spec = reader.spec();
    let samples: Vec<i16> = reader.samples::<i16>().collect::<Result<_, _>>()?;
    let mono: Vec<f32> = samples.chunks(spec.channels as usize).map(|f| f.iter().map(|s| *s as f32).sum::<f32>() / f.len() as f32 / 32768.0).collect();
    Ok(hits(&mono, spec.sample_rate as f32))
}

fn hits(mono: &[f32], rate: f32) -> Vec<HeardNote> {
    let b = bands(mono, rate);
    let mut clear: [f32; 4] = std::array::from_fn(|i| clear_hit(&b.rise, i, &[]));
    if clear.iter().all(|c| *c < 0.05) {
        return vec![];
    }
    let loudest = clear.iter().fold(0.0f32, |m, c| m.max(*c));
    let frames = b.rise.len();
    let around = |f: usize, d: usize| f.saturating_sub(d)..(f + d + 1).min(frames);
    // Relative to a clear hit; a band with next to nothing in it stays silent.
    let rel = |clear: &[f32; 4], f: usize, i: usize| if clear[i] > loudest * 0.002 { b.rise[f][i] / clear[i] } else { 0.0 };
    let near = |clear: &[f32; 4], f: usize, i: usize, d: usize| around(f, d).map(|g| rel(clear, g, i)).fold(0.0f32, f32::max);
    let peak = |clear: &[f32; 4], f: usize, i: usize, d: usize, least: f32| {
        let r = b.rise[f][i];
        rel(clear, f, i) > least && around(f, d).all(|g| if g < f { b.rise[g][i] < r } else { b.rise[g][i] <= r })
    };
    // The rattle of a snare lasts; the click of a kick is gone after 40 ms.
    let lasts = |f: usize, i: usize| {
        let top = around(f, 3).map(|g| b.level[g][i]).fold(1e-9f32, f32::max);
        b.level[(f + 8).min(frames - 1)][i] / top
    };
    // Body and noise together: a kick has only the first, a hat only the second.
    let snares: Vec<bool> = (0..frames).map(|f| peak(&clear, f, 2, 9, 0.42) && near(&clear, f, 1, 3) > 0.25 && lasts(f, 2) > 0.14).collect();
    let by_snare: Vec<bool> = (0..frames).map(|f| around(f, 5).any(|g| snares[g])).collect();
    // Snares are loud at the top too: hats are measured against hats.
    clear[3] = clear_hit(&b.rise, 3, &by_snare);
    // And kicks against kicks: many snares have some bottom of their own.
    let kicks_alone = clear_hit(&b.rise, 0, &by_snare);
    if kicks_alone > 0.0 {
        clear[0] = kicks_alone;
    }
    let clear = &clear;
    let mut out = Vec::new();
    let mut push = |f: usize, pitch: u8, strength: f32| {
        // Seen when it enters the window, a little before the frame's centre.
        let start = (f as f64 * b.frame_secs - 0.004).max(0.0);
        let velocity = (45.0 + 65.0 * strength.min(1.2)).round().min(127.0) as u8;
        out.push(HeardNote { start, end: start + 0.1, pitch, velocity });
    };
    for f in 0..frames {
        if peak(clear, f, 0, 9, if by_snare[f] { 0.75 } else { 0.35 }) {
            // Kicks fall in pitch and reach the bottom late: the hit was at the attack before.
            let attack = |g: &usize| b.rise[*g][1] + b.rise[*g][2] + b.rise[*g][3] + b.rise[*g][0];
            let start = (f.saturating_sub(12)..=f).max_by(|x, y| attack(x).total_cmp(&attack(y))).unwrap_or(f);
            push(start, 36, rel(clear, f, 0));
        }
        if snares[f] {
            push(f, 38, rel(clear, f, 1).min(1.0) * 0.5 + rel(clear, f, 2).min(1.2) * 0.6);
        }
        // A hat under a snare can't be told from the snare itself: left out.
        if !by_snare[f] && peak(clear, f, 3, 8, 0.16) {
            let kick_click = near(clear, f, 0, 4) > 0.35 && (rel(clear, f, 3) < 0.45 || lasts(f, 3) < 0.05);
            if !kick_click {
                let later = (f + 18).min(frames - 1);
                let ring = b.level[later][3] / b.level[(f + 1).min(later)][3].max(1e-9);
                push(f, if ring > 0.3 { 46 } else { 42 }, rel(clear, f, 3));
            }
        }
    }
    out
}

/// In 4/4 the snare nearly always falls on beats 2 and 4. If this one clearly keeps to every other
/// beat, but to 1 and 3 of `grid`: the grid moved by a beat, towards where the kick is stronger.
pub fn bars(hits: &[HeardNote], grid: &Beats) -> Option<Beats> {
    if grid.per_bar != 4 {
        return None;
    }
    let mut on = [[0usize; 4]; 2];
    let mut snares = 0;
    for h in hits {
        let beat = grid.at(h.start);
        let which = match h.pitch { 36 => 0, 38 => 1, _ => continue };
        snares += which;
        if (beat - beat.round()).abs() < 0.12 {
            on[which][beat.round().rem_euclid(4.0) as usize] += 1;
        }
    }
    let [kick, snare] = on;
    let (odd, even) = (snare[1] + snare[3], snare[0] + snare[2]);
    // Only a plain backbeat: enough of them, nearly all there, and shared between the two beats.
    let clear = snares >= 8 && even * 10 >= snares * 7 && odd * 5 <= even && snare[0].min(snare[2]) * 3 >= snare[0].max(snare[2]);
    if !clear {
        return None;
    }
    let by = if kick[1] >= kick[3] { 1.0 } else { -1.0 };
    Some(Beats { first: grid.secs(by).rem_euclid(240.0 / grid.bpm), ..*grid })
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::DrumKit;
    use studio_synth::Played;

    /// 16 bars at 96 BPM of kick, snare and hats that overlap, with soft hits and an open hat.
    pub fn pattern() -> Vec<Played> {
        let step = 60.0 / 96.0 / 4.0;
        let mut out = vec![];
        for bar in 0..16 {
            let mut hit = |s: usize, pitch: u8, velocity: u8| {
                let start = 0.2 + (bar * 16 + s) as f64 * step;
                out.push(Played { start, end: start + 0.1, pitch, velocity });
            };
            for (s, v) in [(0, 115), (7, 90), (10, 105)] { hit(s, 36, v); }
            for s in [4, 12] { hit(s, 38, 105); }
            for s in (0..14).step_by(2) { hit(s, 42, if s % 4 == 0 { 105 } else { 75 }); }
            hit(14, 46, 100);
        }
        out
    }

    /// (found, right) of the hits of `pitches`, and the hits there were.
    pub fn compare(truth: &[Played], heard: &[HeardNote], pitches: &[u8]) -> (usize, usize, usize) {
        let mut left: Vec<&HeardNote> = heard.iter().filter(|h| pitches.contains(&h.pitch)).collect();
        let (found, truth) = (left.len(), truth.iter().filter(|t| pitches.contains(&t.pitch)).collect::<Vec<_>>());
        let right = truth.iter().filter(|t| {
            let i = left.iter().position(|h| (h.start - t.start).abs() < 0.03);
            i.map(|i| left.remove(i)).is_some()
        }).count();
        (found, right, truth.len())
    }

    #[test]
    fn hears_a_beat_on_every_kit() {
        for (name, kit) in DrumKit::presets() {
            let truth = pattern();
            let mono: Vec<f32> = studio_synth::drums(&truth, &kit, &Default::default(), 42.0).iter().map(|f| (f[0] + f[1]) / 2.0).collect();
            let heard = hits(&mono, 48_000.0);
            for (what, pitches, least) in [("kick", &[36u8][..], 0.95), ("snare", &[38][..], 0.9), ("hats", &[42, 46][..], 0.5)] {
                let (found, right, all) = compare(&truth, &heard, pitches);
                println!("{name:8} {what:6} found {found:3} right {right:3} of {all}");
                if std::env::var("SURVEY").is_ok() && found > right {
                    let step = 60.0 / 96.0 / 4.0;
                    let extra: Vec<String> = heard.iter().filter(|h| pitches.contains(&h.pitch) && !truth.iter().any(|t| pitches.contains(&t.pitch) && (t.start - h.start).abs() < 0.03)).take(4)
                        .map(|h| format!("{}@{:.2}", h.pitch, ((h.start - 0.2) / step).rem_euclid(16.0))).collect();
                    println!("    extra: {extra:?}");
                }
                if std::env::var("SURVEY").is_ok() { continue; }
                assert!(right as f32 >= least * all as f32 && right as f32 >= 0.85 * found as f32, "{name} {what}: {found} found, {right} right of {all}");
            }
        }
        assert!(hits(&vec![0.0; 48_000], 48_000.0).is_empty());
    }

    #[test]
    fn the_snare_places_the_bar() {
        // Kick on 1 and 3, snare on 2 and 4, 120 BPM from 0.5 s on.
        let hits: Vec<HeardNote> = (0..64).map(|b| HeardNote { start: 0.5 + b as f64 * 0.5, end: 0.0, pitch: if b % 2 == 0 { 36 } else { 38 }, velocity: 100 }).collect();
        let grid = |first| Beats { bpm: 120.0, first, per_bar: 4 };
        assert_eq!(bars(&hits, &grid(0.5)), None, "already right");
        assert!([0.5, 1.5].contains(&bars(&hits, &grid(1.0)).unwrap().first));
        assert_eq!(bars(&hits[..6], &grid(1.0)), None, "too little to go by");
        assert_eq!(bars(&hits, &Beats { per_bar: 3, ..grid(1.0) }), None);
    }

    /// Drums it was not made with: a sampled kit, where this machine has one.
    #[test]
    fn hears_a_sampled_kit() {
        if crate::synth::soundfont().is_none() { return; }
        let truth = pattern();
        let grid = studio_core::Beats { bpm: 60.0, first: 0.0, per_bar: 4 };
        let notes = truth.iter().map(|p| studio_core::Note { start: p.start, duration: 0.1, pitch: p.pitch, velocity: p.velocity }).collect();
        let track = studio_core::MidiTrack { id: String::new(), name: String::new(), program: 0, drums: true, synth: None, kit: None, notes, path: Default::default(), mix: Default::default() };
        let wav = std::env::temp_dir().join(format!("studio-hits-{}.wav", std::process::id()));
        crate::synth::render(&track, &grid, 42.0, &wav).unwrap();
        let heard = find(&wav).unwrap();
        std::fs::remove_file(&wav).unwrap();
        for (what, pitches, least) in [("kick", &[36u8][..], 0.9), ("snare", &[38][..], 0.9), ("hats", &[42, 46][..], 0.5)] {
            let (found, right, all) = compare(&truth, &heard, pitches);
            println!("sampled  {what:6} found {found:3} right {right:3} of {all}");
            if std::env::var("SURVEY").is_ok() { continue; }
            assert!(right as f32 >= least * all as f32 && right as f32 >= 0.8 * found as f32, "{what}: {found} found, {right} right of {all}");
        }
    }

    /// A look at real material: `HITS_WAV=drums.wav cargo test survey -- --nocapture`.
    #[test]
    fn survey_a_file() {
        let Ok(path) = std::env::var("HITS_WAV") else { return };
        let bpm: f64 = std::env::var("HITS_BPM").unwrap().parse().unwrap();
        let heard = find(Path::new(&path)).unwrap();
        for (what, pitch) in [("kick", 36u8), ("snare", 38), ("closed", 42), ("open", 46)] {
            let times: Vec<f64> = heard.iter().filter(|h| h.pitch == pitch).map(|h| h.start).collect();
            // How well they sit on sixteenths: 1 = all on one phase of the grid, 0 = anywhere.
            let step = 15.0 / bpm;
            let (c, s) = times.iter().fold((0.0, 0.0), |(c, s), t| { let a = std::f64::consts::TAU * t / step; (c + a.cos(), s + a.sin()) });
            let mut beats = [0; 16];
            for t in &times { beats[((t / step).round() as i64).rem_euclid(16) as usize] += 1; }
            println!("{what:6} {:4} hits, on the grid {:.2}, per step {beats:?}", times.len(), (c as f64).hypot(s) / times.len().max(1) as f64);
        }
    }
}
