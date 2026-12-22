//! The built-in synth and drum machine: notes + a sound (`Patch`, `DrumKit`) → audio. Pure Rust, no
//! samples or files, the same result on every machine. Renders whole tracks, not in real time.

pub mod chain;
mod drums;
pub mod file;
mod fx;
pub mod samples;
pub mod strip;
mod voice;

use studio_core::{DrumKit, Patch, SAMPLE_RATE};

pub(crate) const RATE: f32 = SAMPLE_RATE as f32;

/// A note in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Played {
    pub start: f64,
    pub end: f64,
    pub pitch: u8,
    pub velocity: u8,
}

/// `secs` seconds of a synth track, [left, right] per frame. `beat`: seconds, for echoes in time.
pub fn synth(notes: &[Played], patch: &Patch, beat: f64, secs: f64) -> Vec<[f32; 2]> {
    let mut out = in_parallel(notes, secs, |n| voice::length(n, patch), |n, out| voice::play(n, patch, out));
    fx::drive(&mut out, patch.drive);
    fx::chorus(&mut out, patch.chorus);
    fx::delay(&mut out, patch.delay, (beat * 0.75) as f32);
    fx::reverb(&mut out, patch.reverb);
    out
}

/// `secs` seconds of a drum track. `bank`: the samples of the kit (`samples::bank`).
pub fn drums(notes: &[Played], kit: &DrumKit, bank: &samples::Bank, secs: f64) -> Vec<[f32; 2]> {
    // A closed hat stops the open one, as on a real pair.
    let mut hits: Vec<Played> = notes.to_vec();
    hits.sort_by(|a, b| a.start.total_cmp(&b.start));
    let closed: Vec<f64> = hits.iter().filter(|n| studio_core::sound::drum_piece(n.pitch) == 42).map(|n| n.start).collect();
    for h in &mut hits {
        h.end = f64::INFINITY;
        if studio_core::sound::drum_piece(h.pitch) == 46
            && let Some(at) = closed.get(closed.partition_point(|c| *c <= h.start))
        {
            h.end = *at;
        }
    }
    let mut out = in_parallel(&hits, secs, |n| drums::length(n, kit, bank), |n, out| drums::play(n, kit, bank, out));
    fx::drive(&mut out, kit.drive);
    fx::low_pass(&mut out, kit.tone);
    fx::reverb(&mut out, kit.reverb);
    out
}

/// How long before the start of the song a note can begin: one held for longer is steady by then.
const MAX_BEFORE: f64 = 60.0;

/// Sum every note into one buffer, on all cores. `play` adds a note to a buffer that starts with it.
/// Of a note that begins before the song (its start is negative), what sounds after 0 is heard.
fn in_parallel(notes: &[Played], secs: f64, length: impl Fn(&Played) -> f64 + Sync, play: impl Fn(&Played, &mut [[f32; 2]]) + Sync) -> Vec<[f32; 2]> {
    let total = (secs * RATE as f64).round() as usize;
    let mut out = vec![[0.0f32; 2]; total];
    let frame = |secs: f64| (secs.max(0.0) * RATE as f64) as usize;
    let mut notes: Vec<Played> = notes
        .iter()
        .map(|n| Played { start: n.start.max(-MAX_BEFORE), ..*n })
        .filter(|n| n.end > n.start && n.start + length(n) > 0.0 && frame(n.start) < total)
        .collect();
    notes.sort_by(|a, b| a.start.total_cmp(&b.start));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let (length, play) = (&length, &play);
    // Notes in order of time, so each part only needs a buffer for its own stretch.
    let parts: Vec<(usize, Vec<[f32; 2]>)> = std::thread::scope(|scope| {
        let work: Vec<_> = notes
            .chunks(notes.len().div_ceil(cores).max(1))
            .map(|part| {
                scope.spawn(move || {
                    let from = frame(part[0].start);
                    // Its frames that lie before the song, and where it ends.
                    let before = |n: &Played| frame(-n.start);
                    let end = |n: &Played| frame(n.start).saturating_add(frame(length(n))).saturating_add(1).saturating_sub(before(n)).min(total);
                    let to = part.iter().map(end).max().unwrap_or(from).max(from);
                    let mut buf = vec![[0.0f32; 2]; to - from];
                    for n in part {
                        let (at, end, skip) = (frame(n.start), end(n), before(n));
                        if skip == 0 {
                            play(n, &mut buf[at - from..end - from]);
                            continue;
                        }
                        let mut whole = vec![[0.0f32; 2]; skip + end];
                        play(n, &mut whole);
                        for (o, x) in buf.iter_mut().zip(&whole[skip..]) {
                            o[0] += x[0];
                            o[1] += x[1];
                        }
                    }
                    (from, buf)
                })
            })
            .collect();
        work.into_iter().map(|w| w.join().unwrap()).collect()
    });
    for (from, buf) in parts {
        for (o, b) in out[from..].iter_mut().zip(buf) {
            o[0] += b[0];
            o[1] += b[1];
        }
    }
    out
}

/// Repeatable noise, -1..1.
pub(crate) struct Noise(pub u32);

impl Noise {
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// A state-variable filter (stable while its cutoff moves).
#[derive(Default, Clone, Copy)]
pub(crate) struct Filter {
    a: f32,
    b: f32,
    g: f32,
    k: f32,
}

impl Filter {
    pub fn set(&mut self, hz: f32, resonance: f32) {
        self.g = (std::f32::consts::PI * hz.clamp(20.0, RATE * 0.45) / RATE).tan();
        self.k = 2.0 - 1.9 * resonance.clamp(0.0, 1.0);
    }
    /// (low, band, high)
    pub fn run(&mut self, x: f32) -> (f32, f32, f32) {
        let a1 = 1.0 / (1.0 + self.g * (self.g + self.k));
        let v3 = x - self.b;
        let band = a1 * self.a + self.g * a1 * v3;
        let low = self.b + self.g * band;
        self.a = 2.0 * band - self.a;
        self.b = 2.0 * low - self.b;
        (low, band, x - self.k * band - low)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::sound::DRUM_PIECES;

    fn note(start: f64, end: f64, pitch: u8) -> Played {
        Played { start, end, pitch, velocity: 100 }
    }
    fn peak(x: &[[f32; 2]]) -> f32 {
        x.iter().flatten().fold(0.0, |m, s| m.max(s.abs()))
    }
    fn rms(x: &[[f32; 2]]) -> f32 {
        (x.iter().flatten().map(|s| s * s).sum::<f32>() / (2 * x.len()) as f32).sqrt()
    }
    fn at(x: &[[f32; 2]], from: f64, to: f64) -> &[[f32; 2]] {
        &x[(from * 48_000.0) as usize..(to * 48_000.0) as usize]
    }

    #[test]
    fn every_preset_plays_at_a_usable_level() {
        for (name, p) in Patch::presets() {
            assert_eq!(p.clone().clamped(), p, "{name} is within the limits");
            for pitch in [36, 60, 84] {
                let out = synth(&[note(0.1, 1.1, pitch)], &p, 0.5, 2.0);
                assert_eq!(out.len(), 96_000);
                assert!(peak(at(&out, 0.0, 0.099)) < 1e-9, "{name}: silent before the note");
                let (peak, rms) = (peak(&out), rms(at(&out, 0.1, 1.1)));
                assert!((0.03..0.95).contains(&peak) && rms > 0.01, "{name} at {pitch}: peak {peak:.2}, rms {rms:.3}");
                assert!(out.iter().flatten().all(|s| s.is_finite()));
            }
        }
    }

    #[test]
    fn notes_have_the_right_pitch() {
        let plain = Patch { mix: 0.0, detune: 0.0, sweep: 0.0, reverb: 0.0, wave1: Wave::Saw, ..Default::default() };
        for (pitch, hz) in [(45u8, 110.0f64), (69, 440.0), (81, 880.0)] {
            let out = synth(&[note(0.0, 1.0, pitch)], &plain, 0.5, 1.0);
            // Energy at the pitch against a semitone either side.
            let level = |f: f64| {
                let (mut re, mut im) = (0.0f64, 0.0f64);
                let part = at(&out, 0.2, 0.9);
                for (i, s) in part.iter().enumerate() {
                    let a = std::f64::consts::TAU * f * i as f64 / 48_000.0;
                    let x = s[0] as f64 * (std::f64::consts::PI * i as f64 / part.len() as f64).sin().powi(2);
                    re += x * a.cos();
                    im += x * a.sin();
                }
                re.hypot(im)
            };
            assert!(level(hz) > 20.0 * level(hz * 1.0595) && level(hz) > 20.0 * level(hz / 1.0595), "{pitch}");
        }
    }

    #[test]
    fn bass_stays_in_the_middle_and_pads_are_wide() {
        let side = |name| {
            let out = synth(&[note(0.0, 1.0, 40)], &Patch::preset(name).unwrap(), 0.5, 1.0);
            let (m, s) = out.iter().fold((0.0, 0.0), |(m, s), f| (m + (f[0] + f[1]).powi(2), s + (f[0] - f[1]).powi(2)));
            (s / m).sqrt()
        };
        assert!(side("sub bass") < 0.01 && side("acid bass") < 0.01 && side("warm pad") > 0.2);
    }

    #[test]
    fn a_note_ends_after_its_release() {
        let p = Patch { release: 0.1, sustain: 1.0, reverb: 0.0, ..Default::default() };
        let out = synth(&[note(0.0, 0.5, 60)], &p, 0.5, 1.0);
        assert!(peak(at(&out, 0.4, 0.5)) > 0.05 && peak(at(&out, 0.75, 1.0)) < 0.002);
    }

    #[test]
    fn every_drum_plays_and_can_be_shaped() {
        for (name, kit) in DrumKit::presets() {
            assert_eq!(kit.clone().checked().unwrap(), kit, "{name}");
            for (pitch, piece) in DRUM_PIECES {
                let out = drums(&[note(0.0, 0.1, pitch)], &kit, &Default::default(), 1.0);
                let p = peak(&out);
                assert!((0.05..0.99).contains(&p), "{name} {piece}: peak {p:.2}");
            }
        }
        let long = |decay| {
            let kit = DrumKit { pieces: [("kick".to_string(), DrumPiece { decay, ..Default::default() })].into(), reverb: 0.0, ..Default::default() };
            rms(at(&drums(&[note(0.0, 0.1, 36)], &kit, &Default::default(), 1.0), 0.3, 0.6))
        };
        assert!(long(3.0) > 5.0 * long(0.5));
        assert!(DrumKit { pieces: [("gong".to_string(), DrumPiece::default())].into(), ..Default::default() }.checked().is_err());
        // A closed hat cuts the open one short.
        let kit = DrumKit { reverb: 0.0, ..Default::default() };
        let open = drums(&[note(0.0, 0.1, 46)], &kit, &Default::default(), 0.4);
        let cut = drums(&[note(0.0, 0.1, 46), note(0.1, 0.2, 42)], &kit, &Default::default(), 0.4);
        assert!(rms(at(&cut, 0.2, 0.4)) < 0.3 * rms(at(&open, 0.2, 0.4)));
    }

    #[test]
    fn notes_before_the_start_do_not_pile_up_on_it() {
        let kit = DrumKit { reverb: 0.0, ..Default::default() };
        let drum = |notes: &[Played]| drums(notes, &kit, &Default::default(), 1.0);
        assert!(peak(&drum(&[note(-30.0, -29.9, 36), note(-20.0, -19.9, 38), note(-10.0, -9.9, 42)])) == 0.0, "long over");
        // One that still rings at 0 goes on from there, as if the song had begun earlier.
        let whole = drum(&[note(0.0, 0.1, 49)]);
        let late = drum(&[note(-0.25, -0.15, 49)]);
        assert!(peak(&late) > 0.01 && (rms(at(&late, 0.0, 0.2)) / rms(at(&whole, 0.25, 0.45)) - 1.0).abs() < 0.1);
        let p = Patch { mix: 0.0, detune: 0.0, noise: 0.0, delay: 0.0, reverb: 0.0, chorus: 0.0, ..Default::default() };
        let whole = synth(&[note(0.0, 1.0, 60)], &p, 0.5, 1.0);
        let late = synth(&[note(-0.25, 0.75, 60)], &p, 0.5, 1.0);
        assert!(at(&late, 0.0, 0.7).iter().zip(at(&whole, 0.25, 0.95)).all(|(a, b)| (a[0] - b[0]).abs() < 1e-5));
        // Absurd lengths are cut off, not a crash.
        assert!(synth(&[note(-1e300, 1e300, 60), note(0.5, 1e300, 60)], &p, 0.5, 1.0).iter().flatten().all(|s| s.is_finite()));
    }

    #[test]
    fn samples_play_in_place_of_a_piece() {
        let mut kit = DrumKit { reverb: 0.0, drive: 0.0, ..Default::default() };
        kit.samples.insert("snare".into(), "mine".into());
        let bank: samples::Bank = [("mine".to_string(), std::sync::Arc::new(vec![[0.5f32, 0.25]; 4800]))].into();
        let play = |kit: &DrumKit, pitch| drums(&[note(0.1, 0.2, pitch)], kit, &bank, 1.0);
        let out = play(&kit, 38);
        let l = |x: &[[f32; 2]], t: f64| x[(t * 48_000.0) as usize];
        assert!(l(&out, 0.05) == [0.0; 2] && l(&out, 0.15)[0] > 0.2 && (l(&out, 0.15)[1] / l(&out, 0.15)[0] - 0.5).abs() < 0.02 && l(&out, 0.25) == [0.0; 2]);
        // An octave up it is half as long; the other pieces are as before.
        kit.pieces.insert("snare".into(), DrumPiece { tune: 12.0, ..Default::default() });
        assert!(l(&play(&kit, 38), 0.16) == [0.0; 2]);
        assert!(play(&kit, 36) == drums(&[note(0.1, 0.2, 36)], &DrumKit { samples: Default::default(), ..kit.clone() }, &bank, 1.0));
        // A sample that is gone: the built-in sound.
        assert!(peak(&drums(&[note(0.1, 0.2, 38)], &kit, &Default::default(), 1.0)) > 0.05);
    }

    use studio_core::{DrumPiece, Wave};

    #[test]
    fn is_repeatable_and_fast() {
        let notes: Vec<Played> = (0..2000).map(|i| note(i as f64 * 0.12, i as f64 * 0.12 + 0.3, 40 + (i % 40) as u8)).collect();
        let p = Patch::preset("warm pad").unwrap();
        let t = std::time::Instant::now();
        let a = synth(&notes, &p, 0.5, 245.0);
        println!("4 minutes, 2000 notes: {:.2} s", t.elapsed().as_secs_f32());
        assert!(t.elapsed().as_secs() < 20);
        assert!(a == synth(&notes, &p, 0.5, 245.0));
    }
}
