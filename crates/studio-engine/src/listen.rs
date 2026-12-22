//! Ears for agents, who can't hear: what a piece of audio is like, in numbers and plain words, and
//! what happens in a song bar by bar.

use anyhow::{Context, Result, bail};
use rustfft::{FftPlanner, num_complex::Complex32};
use serde::Serialize;
use std::path::Path;
use studio_core::Beats;

pub struct Audio {
    /// [left, right], -1..1.
    pub frames: Vec<[f32; 2]>,
    pub rate: f32,
}

pub fn load(wav: &Path) -> Result<Audio> {
    let mut r = hound::WavReader::open(wav).with_context(|| wav.display().to_string())?;
    let spec = r.spec();
    if spec.channels != 2 {
        bail!("{} is not stereo", wav.display());
    }
    let s: Vec<i16> = r.samples::<i16>().collect::<Result<_, _>>()?;
    Ok(Audio { frames: s.chunks_exact(2).map(|f| [f[0] as f32 / 32768.0, f[1] as f32 / 32768.0]).collect(), rate: spec.sample_rate as f32 })
}

impl Audio {
    /// Add another track with its [left, right] gain.
    pub fn add(&mut self, other: &Audio, gain: [f32; 2]) {
        self.frames.resize(self.frames.len().max(other.frames.len()), [0.0; 2]);
        for (a, b) in self.frames.iter_mut().zip(&other.frames) {
            a[0] += b[0] * gain[0];
            a[1] += b[1] * gain[1];
        }
    }
    fn part(&self, from: f64, to: f64) -> &[[f32; 2]] {
        let at = |s: f64| ((s.max(0.0) * self.rate as f64) as usize).min(self.frames.len());
        &self.frames[at(from)..at(to).max(at(from))]
    }
}

fn db(x: f32) -> f32 {
    (20.0 * x.max(1e-5).log10() * 10.0).round() / 10.0
}

fn rms(x: &[[f32; 2]]) -> f32 {
    (x.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum::<f32>() / (2 * x.len()).max(1) as f32).sqrt()
}

#[derive(Debug, Clone, Serialize)]
pub struct Sound {
    /// While it sounds: silence is left out.
    pub loudness_db: f32,
    pub peak_db: f32,
    /// Part of the time it sounds, 0..1.
    pub active: f32,
    /// Hz: the middle of its spectrum.
    pub brightness_hz: f32,
    /// Percent of the energy: under 150 Hz, 150-600, 600-3000, over 3000.
    pub sub_low_mid_high: [u32; 4],
    /// 0 = mono, 1 = as much difference between the sides as in common.
    pub width: f32,
    /// How far attacks stand out over the average, in dB.
    pub punch_db: f32,
    /// The same, for people.
    pub words: Vec<&'static str>,
}

const WINDOW: usize = 4096;

/// The power spectrum of the sounding parts of `x`, one value per bin.
fn spectrum(x: &[[f32; 2]]) -> Vec<f32> {
    let fft = FftPlanner::new().plan_fft_forward(WINDOW);
    let mut sum = vec![0.0f32; WINDOW / 2];
    let mut buf = vec![Complex32::default(); WINDOW];
    // Enough windows for a good average, however long the audio.
    let hop = (x.len() / 600).max(WINDOW / 2);
    for start in (0..x.len().saturating_sub(WINDOW / 4)).step_by(hop) {
        for (i, b) in buf.iter_mut().enumerate() {
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos();
            *b = Complex32::new(x.get(start + i).map_or(0.0, |f| (f[0] + f[1]) * 0.5 * w), 0.0);
        }
        fft.process(&mut buf);
        for (s, b) in sum.iter_mut().zip(&buf) {
            *s += b.norm_sqr();
        }
    }
    sum
}

/// None if it is silent.
pub fn sound(audio: &Audio, from: f64, to: f64) -> Option<Sound> {
    let x = audio.part(from, to);
    let block = (audio.rate * 0.02) as usize;
    let mut levels: Vec<f32> = x.chunks(block).map(rms).collect();
    let loudest = levels.iter().copied().fold(0.0, f32::max);
    if loudest < 0.001 {
        return None;
    }
    let sounding: Vec<f32> = levels.iter().copied().filter(|l| *l > loudest * 0.03).collect();
    let loudness = (sounding.iter().map(|l| l * l).sum::<f32>() / sounding.len() as f32).sqrt();
    levels.sort_by(f32::total_cmp);
    let high = levels[((levels.len() - 1) as f32 * 0.97) as usize];
    let spec = spectrum(x);
    let hz = |bin: usize| bin as f32 * audio.rate / WINDOW as f32;
    let total: f32 = spec.iter().skip(2).sum::<f32>().max(1e-12);
    // Amplitudes, not powers: closer to how bright it seems.
    let (mut a, mut b) = (0.0, 0.0);
    for (i, p) in spec.iter().enumerate().skip(2) {
        a += p.sqrt() * hz(i);
        b += p.sqrt();
    }
    let brightness = a / b.max(1e-9);
    let share = |lo: f32, hi: f32| (spec.iter().enumerate().skip(2).filter(|(i, _)| (lo..hi).contains(&hz(*i))).map(|(_, p)| p).sum::<f32>() / total * 100.0).round() as u32;
    let (mid, side) = x.iter().fold((0.0f32, 0.0f32), |(m, s), f| (m + (f[0] + f[1]).powi(2), s + (f[0] - f[1]).powi(2)));
    let width = ((side / mid.max(1e-9)).sqrt() * 100.0).round() / 100.0;
    let bands = [share(0.0, 150.0), share(150.0, 600.0), share(600.0, 3000.0), share(3000.0, 30_000.0)];
    let punch = db(high) - db(loudness);
    let mut words = vec![];
    words.push(if brightness < 900.0 { "dark" } else if brightness < 2200.0 { "warm" } else if brightness < 4500.0 { "clear" } else { "bright" });
    if bands[0] + bands[1] < 25 { words.push("thin") }
    if bands[0] > 55 { words.push("deep") }
    words.push(if width < 0.06 { "mono" } else if width < 0.35 { "narrow" } else { "wide" });
    if punch > 5.5 { words.push("punchy") } else if punch < 2.5 { words.push("steady") }
    Some(Sound {
        loudness_db: db(loudness),
        peak_db: db(x.iter().flatten().fold(0.0, |m, s| m.max(s.abs()))),
        active: (sounding.len() as f32 / levels.len() as f32 * 100.0).round() / 100.0,
        brightness_hz: brightness.round(),
        sub_low_mid_high: bands,
        width,
        punch_db: (punch * 10.0).round() / 10.0,
        words,
    })
}

/// Start and end in seconds of every bar of the song.
pub fn bar_times(grid: &Beats, secs: f64) -> Vec<(f64, f64)> {
    let per_bar = grid.per_bar as f64;
    (0..).map(|b| (grid.secs(b as f64 * per_bar), grid.secs((b + 1) as f64 * per_bar))).take_while(|(from, _)| *from < secs - 0.05).collect()
}

/// One digit per bar: 0 silent … 9 as loud as the loudest bar.
pub fn energy(audio: &Audio, bars: &[(f64, f64)]) -> String {
    let levels: Vec<f32> = bars.iter().map(|(a, b)| rms(audio.part(*a, *b))).collect();
    let top = levels.iter().copied().fold(0.0, f32::max);
    if top < 0.0015 {
        return "0".repeat(levels.len());
    }
    // 4 dB per step: a quiet part is still heard.
    levels.iter().map(|l| ((9.0 + 20.0 * (l / top).max(1e-6).log10() / 4.0).round().clamp(0.0, 9.0) as u8 + b'0') as char).collect()
}

/// The chord of each bar, "-" where there is none to hear. `audio`: the pitched tracks (no drums, no voice).
pub fn chords(audio: &Audio, bars: &[(f64, f64)]) -> Vec<String> {
    const NAMES: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"];
    let whole = rms(&audio.frames);
    bars.iter()
        .map(|(from, to)| {
            let x = audio.part(*from, *to);
            if x.len() < WINDOW || rms(x) < whole * 0.08 || whole < 0.001 {
                return "-".into();
            }
            let spec = spectrum_fine(x);
            // How strong each MIDI pitch is.
            let mut level = [0.0f32; 128];
            for (i, x) in spec.iter().enumerate() {
                let hz = i as f32 * audio.rate / (4 * WINDOW) as f32;
                if !(50.0..2000.0).contains(&hz) {
                    continue;
                }
                let pitch = 69.0 + 12.0 * (hz / 440.0).log2();
                // Only what is in tune with a note, not what lies between two.
                let off = (pitch - pitch.round()).abs();
                level[pitch.round() as usize] += (1.0 - off * 3.0).max(0.0) * x;
            }
            let mut tones = [0.0f32; 12];
            let mut bass = [0.0f32; 12];
            for p in 0..128usize {
                // Overtones are not notes: the third (an octave and a fifth up) and fifth (two octaves and
                // a third) of a note below would add a fifth and a third that nobody plays.
                let below = |n: usize| p.checked_sub(n).map_or(0.0, |q| level[q]);
                let own = (level[p] - 0.75 * below(19) - 0.5 * below(28)).max(0.0);
                tones[p % 12] += own;
                if p < 56 {
                    bass[p % 12] += own;
                }
            }
            let norm = |v: &mut [f32; 12]| {
                let len = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
                v.iter_mut().for_each(|x| *x /= len);
            };
            norm(&mut tones);
            norm(&mut bass);
            let score = |root: usize, third: usize| {
                let has = |n: usize| tones[(root + n) % 12];
                // The other third speaks against it; the bass usually plays the root.
                has(0) + has(third) + 0.8 * has(7) - 0.6 * has(if third == 3 { 4 } else { 3 }) + 0.35 * bass[root]
            };
            let (best, minor, _) = (0..12)
                .flat_map(|r| [(r, false, score(r, 4)), (r, true, score(r, 3))])
                .max_by(|a, b| a.2.total_cmp(&b.2))
                .unwrap();
            format!("{}{}", NAMES[best], if minor { "m" } else { "" })
        })
        .collect()
}

/// Amplitude spectrum with four times the resolution: low notes are close together.
fn spectrum_fine(x: &[[f32; 2]]) -> Vec<f32> {
    let n = WINDOW * 4;
    let fft = FftPlanner::new().plan_fft_forward(n);
    let mut sum = vec![0.0f32; n / 2];
    let mut buf = vec![Complex32::default(); n];
    for start in (0..x.len()).step_by(n / 2) {
        for (i, b) in buf.iter_mut().enumerate() {
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos();
            *b = Complex32::new(x.get(start + i).map_or(0.0, |f| (f[0] + f[1]) * 0.5 * w), 0.0);
        }
        fft.process(&mut buf);
        for (s, b) in sum.iter_mut().zip(&buf) {
            *s += b.norm();
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::Patch;
    use studio_synth::Played;

    fn play(notes: &[Played], patch: &Patch, secs: f64) -> Audio {
        Audio { frames: studio_synth::synth(notes, patch, 0.5, secs), rate: 48_000.0 }
    }

    #[test]
    fn hears_chords_on_different_sounds() {
        // Am F C G / Dm E(major) Fm Bb, with the bass an octave down.
        let want = ["Am", "F", "C", "G", "Dm", "E", "Fm", "Bb"];
        let roots = [(57, 3), (53, 4), (60, 4), (55, 4), (62, 3), (52, 4), (53, 3), (58, 4)];
        for sound in ["keys", "strings", "organ", "warm pad", "pluck", "lead", "soft lead", "chip"] {
            let notes: Vec<Played> = roots
                .iter()
                .enumerate()
                .flat_map(|(bar, (root, third))| {
                    [root - 24, *root, root + third, root + 7].map(|p| Played { start: bar as f64 * 2.0, end: bar as f64 * 2.0 + 1.8, pitch: p as u8, velocity: 90 })
                })
                .collect();
            let audio = play(&notes, &Patch::preset(sound).unwrap(), 16.0);
            let bars = bar_times(&Beats { bpm: 120.0, first: 0.0, per_bar: 4 }, 16.0);
            assert_eq!(bars.len(), 8);
            assert_eq!(chords(&audio, &bars), want, "{sound}");
        }
    }

    #[test]
    fn describes_sounds_and_bars() {
        let note = |start: f64, end: f64, pitch| Played { start, end, pitch, velocity: 100 };
        let bass = play(&[note(0.0, 4.0, 33)], &Patch::preset("sub bass").unwrap(), 8.0);
        let chip = play(&[note(0.0, 4.0, 84)], &Patch::preset("chip").unwrap(), 8.0);
        let (b, c) = (sound(&bass, 0.0, 8.0).unwrap(), sound(&chip, 0.0, 8.0).unwrap());
        assert!(b.brightness_hz < 900.0 && b.words.contains(&"dark") && b.words.contains(&"deep"), "{b:?}");
        assert!(c.brightness_hz > 3.0 * b.brightness_hz && c.words.contains(&"thin") && c.words.contains(&"mono"), "{c:?}");
        assert!((0.45..0.6).contains(&b.active));
        assert!(sound(&bass, 6.0, 8.0).is_none(), "silence");
        let bars = bar_times(&Beats { bpm: 120.0, first: 0.0, per_bar: 4 }, 8.0);
        assert!(energy(&bass, &bars).ends_with('0') && energy(&bass, &bars).starts_with('9'));
        assert_eq!(chords(&bass, &bars)[3], "-");
    }
}
