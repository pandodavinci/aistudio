//! The sections of a song (intro, verse, chorus…): where the music changes, and which parts are alike.
//! Songs move in phrases of four bars, so sections begin on them. A first guess for the user to correct.

use rustfft::{FftPlanner, num_complex::Complex32};
use studio_core::Section;

use crate::listen::Audio;

/// Bars per phrase.
const PHRASE: usize = 4;
const TONES: usize = 12;
const BANDS: [(f32, f32); 7] = [(30.0, 90.0), (90.0, 200.0), (200.0, 500.0), (500.0, 1200.0), (1200.0, 3000.0), (3000.0, 7000.0), (7000.0, 16000.0)];

/// What a bar is like: its harmony and how its loudness spreads from deep to high.
struct Bar {
    tones: [f32; TONES],
    bands: [f32; BANDS.len()],
}

fn bars(audio: &Audio, times: &[(f64, f64)]) -> Vec<Bar> {
    const WINDOW: usize = 8192;
    let fft = FftPlanner::new().plan_fft_forward(WINDOW);
    let shape: Vec<f32> = (0..WINDOW).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos()).collect();
    let mut buf = vec![Complex32::default(); WINDOW];
    times
        .iter()
        .map(|(from, to)| {
            let at = |s: f64| ((s.max(0.0) * audio.rate as f64) as usize).min(audio.frames.len());
            let x = &audio.frames[at(*from)..at(*to).max(at(*from))];
            let (mut tones, mut bands) = ([0.0f32; TONES], [0.0f32; BANDS.len()]);
            for start in (0..x.len()).step_by(WINDOW) {
                for (i, b) in buf.iter_mut().enumerate() {
                    *b = Complex32::new(x.get(start + i).map_or(0.0, |f| (f[0] + f[1]) * 0.5 * shape[i]), 0.0);
                }
                fft.process(&mut buf);
                for (k, c) in buf[..WINDOW / 2].iter().enumerate() {
                    let (hz, level) = (k as f32 * audio.rate / WINDOW as f32, c.norm());
                    if (100.0..2000.0).contains(&hz) {
                        tones[(69.0 + 12.0 * (hz / 440.0).log2()).round() as usize % TONES] += level;
                    }
                    if let Some(b) = BANDS.iter().position(|(lo, hi)| (*lo..*hi).contains(&hz)) {
                        bands[b] += level * level;
                    }
                }
            }
            let sum = tones.iter().map(|t| t * t).sum::<f32>().sqrt().max(1e-9);
            Bar { tones: tones.map(|t| t / sum), bands: bands.map(|b| (b / x.len().max(1) as f32 + 1e-9).log10()) }
        })
        .collect()
}

/// How different two stretches of bars are: 0 = the same.
fn distance(all: &[Bar], a: std::ops::Range<usize>, b: std::ops::Range<usize>, spread: &[f32; BANDS.len()]) -> f32 {
    let mean = |r: std::ops::Range<usize>| {
        let n = r.len().max(1) as f32;
        let mut m = ([0.0f32; TONES], [0.0f32; BANDS.len()]);
        for bar in &all[r] {
            m.0.iter_mut().zip(bar.tones).for_each(|(x, y)| *x += y / n);
            m.1.iter_mut().zip(bar.bands).for_each(|(x, y)| *x += y / n);
        }
        m
    };
    let (a, b) = (mean(a), mean(b));
    let tones = a.0.iter().zip(b.0).map(|(x, y)| (x - y).powi(2)).sum::<f32>().sqrt();
    let bands = (a.1.iter().zip(b.1).zip(spread).map(|((x, y), s)| ((x - y) / s).powi(2)).sum::<f32>() / BANDS.len() as f32).sqrt();
    0.8 * tones + bands
}

/// `voice`: the vocals alone, if the song is split. Empty for something too short to have sections.
pub fn find(song: &Audio, voice: Option<&Audio>, times: &[(f64, f64)]) -> Vec<Section> {
    let n = times.len();
    if n < 2 * PHRASE {
        return vec![];
    }
    let all = bars(song, times);
    // How much each band varies over the song: what never changes says nothing.
    let spread: [f32; BANDS.len()] = std::array::from_fn(|b| {
        let mean = all.iter().map(|x| x.bands[b]).sum::<f32>() / n as f32;
        (all.iter().map(|x| (x.bands[b] - mean).powi(2)).sum::<f32>() / n as f32).sqrt().max(0.25)
    });
    // How much changes at each bar line, looking a phrase back and ahead.
    let change: Vec<f32> = (0..n).map(|i| if i < 2 || i + 2 > n { 0.0 } else { distance(&all, i.saturating_sub(PHRASE)..i, i..(i + PHRASE).min(n), &spread) }).collect();
    // Which bars phrases begin on: where most changes are.
    let phase = (0..PHRASE)
        .max_by(|a, b| {
            // Squared: one clear change counts for more than two half ones around it.
            let sum = |p: usize| change.iter().skip(p).step_by(PHRASE).map(|c| c * c).sum::<f32>() / change.iter().skip(p).step_by(PHRASE).count().max(1) as f32;
            sum(*a).total_cmp(&sum(*b))
        })
        .unwrap();
    let lines: Vec<usize> = (phase..n).step_by(PHRASE).filter(|i| *i >= 2 && *i + 2 <= n).collect();
    let mean = lines.iter().map(|i| change[*i]).sum::<f32>() / lines.len().max(1) as f32;
    let mut starts = vec![0];
    starts.extend(lines.iter().copied().filter(|i| change[*i] > mean.max(0.35)));
    // A section of more than 16 bars: divided where it changes most.
    let mut i = 0;
    while i < starts.len() {
        let (a, b) = (starts[i], starts.get(i + 1).copied().unwrap_or(n));
        let inside = lines.iter().copied().filter(|l| *l >= a + PHRASE && *l + PHRASE <= b);
        match inside.max_by(|x, y| change[*x].total_cmp(&change[*y])) {
            Some(cut) if b - a > 16 => starts.insert(i + 1, cut),
            _ => i += 1,
        }
    }
    let parts: Vec<std::ops::Range<usize>> = (0..starts.len()).map(|i| starts[i]..starts.get(i + 1).copied().unwrap_or(n)).collect();

    // Parts that are alike share a letter.
    let mut kinds: Vec<Vec<usize>> = vec![];
    for i in 0..parts.len() {
        let near = kinds.iter_mut().map(|k| (distance(&all, parts[k[0]].clone(), parts[i].clone(), &spread), k)).min_by(|a, b| a.0.total_cmp(&b.0));
        match near {
            Some((d, k)) if d < 0.6 => k.push(i),
            _ => kinds.push(vec![i]),
        }
    }
    let kind = |i: usize| kinds.iter().position(|k| k.contains(&i)).unwrap();
    let level = |a: &Audio, r: &std::ops::Range<usize>| {
        let at = |s: f64| ((s.max(0.0) * a.rate as f64) as usize).min(a.frames.len());
        let x = &a.frames[at(times[r.start].0)..at(times[r.end - 1].1).max(at(times[r.start].0))];
        (x.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum::<f32>() / (2 * x.len()).max(1) as f32).sqrt()
    };
    let loud: Vec<f32> = parts.iter().map(|p| level(song, p)).collect();
    let loudest = loud.iter().copied().fold(1e-9, f32::max);
    let sung: Vec<bool> = match voice {
        Some(v) => {
            let l: Vec<f32> = parts.iter().map(|p| level(v, p)).collect();
            let top = l.iter().copied().fold(0.0, f32::max);
            l.iter().map(|x| top > 0.004 && *x > top * 0.3).collect()
        }
        None => vec![false; parts.len()],
    };
    let any_voice = sung.iter().any(|s| *s);
    // The chorus: the loudest kind that is sung, one that comes back if there is any.
    let score = |k: &Vec<usize>| {
        let sung: Vec<usize> = k.iter().copied().filter(|i| sung[*i]).collect();
        if sung.is_empty() { 0.0 } else { sung.iter().map(|i| loud[*i]).sum::<f32>() / sung.len() as f32 * if sung.len() > 1 { 1.25 } else { 1.0 } }
    };
    let chorus = (0..kinds.len()).max_by(|a, b| score(&kinds[*a]).total_cmp(&score(&kinds[*b]))).filter(|k| any_voice && kinds.iter().filter(|k| score(k) > 0.0).count() > 1 && score(&kinds[*k]) > 0.0);
    let last = parts.len() - 1;
    let names: Vec<String> = (0..parts.len())
        .map(|i| {
            if i == 0 && last > 0 && !sung[0] && (any_voice || loud[0] < loudest * 0.7) {
                "Intro".into()
            } else if i == last && last > 0 && !sung[last] && (any_voice || loud[last] < loudest * 0.7) {
                "Outro".into()
            } else if !any_voice {
                format!("Part {}", (b'A' + (kind(i) as u8).min(25)) as char)
            } else if !sung[i] {
                "Break".into()
            } else if Some(kind(i)) == chorus {
                "Chorus".into()
            } else {
                "Verse".into()
            }
        })
        .collect();
    // Neighbours of the same kind are one section (unless that makes it very long).
    let mut out: Vec<Section> = vec![];
    for (p, name) in parts.iter().zip(names) {
        match out.last_mut() {
            Some(s) if s.name == name && s.bars as usize + p.len() <= 16 => s.bars += p.len() as i64,
            _ => out.push(Section { name, bar: p.start as i64, bars: p.len() as i64 }),
        }
    }
    Section::number(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::{Beats, DrumKit, Patch};
    use studio_synth::Played;

    #[test]
    fn finds_the_parts_of_a_song() {
        // Intro 4 (pad), verse 8, chorus 8 (loud, other chords), verse 8, chorus 8, outro 4; 2 s a bar.
        let plan = [("i", 4), ("v", 8), ("c", 8), ("v", 8), ("c", 8), ("o", 4)];
        let (mut pad, mut lead, mut beat) = (vec![], vec![], vec![]);
        let mut bar = 0;
        for (kind, bars) in plan {
            for b in 0..bars {
                let t = (bar + b) as f64 * 2.0;
                let chords: [i32; 4] = if kind == "c" { [65, 60, 67, 62] } else { [57, 57, 53, 55] };
                let root = chords[b % 4];
                for p in [root - 12, root, root + if root == 57 || root == 62 { 3 } else { 4 }, root + 7] {
                    pad.push(Played { start: t, end: t + 1.95, pitch: p as u8, velocity: if kind == "c" { 115 } else { 70 } });
                }
                if kind == "v" || kind == "c" {
                    for s in 0..4 {
                        lead.push(Played { start: t + s as f64 * 0.5, end: t + s as f64 * 0.5 + 0.4, pitch: (root + [12, 14, 12, 19][s]) as u8, velocity: if kind == "c" { 110 } else { 85 } });
                        beat.push(Played { start: t + s as f64 * 0.5, end: t + s as f64 * 0.5 + 0.1, pitch: if s % 2 == 0 { 36 } else { 38 }, velocity: if kind == "c" { 115 } else { 80 } });
                    }
                }
            }
            bar += bars;
        }
        let secs = bar as f64 * 2.0;
        let audio = |frames| Audio { frames, rate: 48_000.0 };
        let mut song = audio(studio_synth::synth(&pad, &Patch::preset("strings").unwrap(), 0.5, secs));
        let voice = audio(studio_synth::synth(&lead, &Patch::preset("soft lead").unwrap(), 0.5, secs));
        song.add(&voice, [1.0; 2]);
        song.add(&audio(studio_synth::drums(&beat, &DrumKit::default(), &Default::default(), secs)), [0.8; 2]);
        let times = crate::listen::bar_times(&Beats { bpm: 120.0, first: 0.0, per_bar: 4 }, secs);
        let show = |s: Vec<Section>| s.iter().map(|s| format!("{} {}+{}", s.name, s.bar, s.bars)).collect::<Vec<_>>();
        assert_eq!(show(find(&song, Some(&voice), &times)), ["Intro 0+4", "Verse 1 4+8", "Chorus 1 12+8", "Verse 2 20+8", "Chorus 2 28+8", "Outro 36+4"]);
        // Without the voice: the same places, letters for names.
        assert_eq!(show(find(&song, None, &times)), ["Intro 0+4", "Part B 1 4+8", "Part C 1 12+8", "Part B 2 20+8", "Part C 2 28+8", "Outro 36+4"]);
        assert!(find(&song, None, &times[..6]).is_empty());
    }
}
