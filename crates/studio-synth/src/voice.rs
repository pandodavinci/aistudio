//! One synth note.

use crate::{Filter, Noise, Played, RATE};
use std::f32::consts::TAU;
use studio_core::{Patch, Wave};

/// How long a note sounds, release included.
pub fn length(n: &Played, p: &Patch) -> f64 {
    n.end - n.start + p.release as f64
}

/// Rounds off the corner of a saw or square where it jumps: without it high notes sound harsh.
fn blep(phase: f32, step: f32) -> f32 {
    if phase < step {
        let t = phase / step;
        t + t - t * t - 1.0
    } else if phase > 1.0 - step {
        let t = (phase - 1.0) / step;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

fn wave(w: Wave, phase: f32, step: f32) -> f32 {
    match w {
        Wave::Sine => (phase * TAU).sin(),
        Wave::Triangle => 1.0 - 4.0 * (phase - 0.5).abs(),
        // Saw and square carry more energy: brought to the loudness of the others.
        Wave::Saw => 0.6 * (2.0 * phase - 1.0 - blep(phase, step)),
        Wave::Square => {
            let half = (phase + 0.5).fract();
            0.5 * (if phase < 0.5 { 1.0 } else { -1.0 } + blep(phase, step) - blep(half, step))
        }
    }
}

pub fn play(n: &Played, p: &Patch, out: &mut [[f32; 2]]) {
    let hz = 440.0 * 2f32.powf((n.pitch as f32 - 69.0) / 12.0);
    let step2 = hz * 2f32.powf(p.interval / 12.0) / RATE;
    // Oscillator 2 is out of tune one way on the left, the other way on the right.
    let spread = [2f32.powf(p.detune / 1200.0), 2f32.powf(-p.detune / 1200.0)];
    // Without detune both sides are the same: deep bass belongs in the middle.
    let apart = 0.35 * (p.detune / 8.0).min(1.0);
    let (mut ph1, mut ph2, mut ph_sub) = (0.0f32, [0.0f32, apart], 0.0f32);
    let mut filters = [Filter::default(); 2];
    let mut noise = Noise(0x9E37_79B9 ^ ((n.pitch as u32) << 8) ^ (n.start * 1000.0) as u32 | 1);
    let velocity = n.velocity as f32 / 127.0;
    let gain = 0.3 * velocity.powf(1.5);
    // Harder notes are brighter; higher notes open the filter with them.
    let base = p.cutoff * (hz / 261.6).sqrt() * (0.6 + 0.5 * velocity);
    let held = ((n.end - n.start) * RATE as f64) as usize;
    let (attack, decay, release) = (p.attack.max(0.001) * RATE, p.decay * RATE, p.release * RATE);
    let mut level = 0.0f32;
    let mut at_end = 0.0f32;
    for (i, frame) in out.iter_mut().enumerate() {
        let t = i as f32;
        if i % 16 == 0 {
            let open = p.sweep * (-3.0 * t / RATE / p.sweep_time).exp();
            for f in &mut filters {
                f.set(base * 2f32.powf(open), p.resonance);
            }
        }
        level = if i < held {
            let l = if t < attack { t / attack } else { p.sustain + (1.0 - p.sustain) * (-4.0 * (t - attack) / decay).exp() };
            at_end = l;
            l
        } else {
            // To -52 dB, then a straight line to zero over the last tenth.
            let r = (i - held) as f32 / release;
            at_end * (-6.0 * r).exp() * ((1.0 - r) * 10.0).clamp(0.0, 1.0)
        };
        let bend = if p.vibrato > 0.0 {
            // Comes in after a moment, as a player would.
            let depth = p.vibrato * (t / RATE * 2.0 - 0.4).clamp(0.0, 1.0);
            2f32.powf(depth * (TAU * 5.5 * t / RATE).sin() / 1200.0)
        } else {
            1.0
        };
        let step1 = hz / RATE * bend;
        ph1 = (ph1 + step1).fract();
        ph_sub = (ph_sub + step1 * 0.5).fract();
        let breath = if p.noise > 0.0 { noise.next() * p.noise * 0.5 } else { 0.0 };
        let sub = p.sub * 0.7 * (ph_sub * TAU).sin();
        for c in 0..2 {
            let s2 = (step2 * bend * spread[c]).min(0.45);
            ph2[c] = (ph2[c] + s2).fract();
            let two = wave(p.wave2, ph2[c], s2);
            // The bend of the tone fades with the note: struck things start bright.
            let fm = p.fm * p.fm * 1.6 * level;
            let one = wave(p.wave1, (ph1 + fm * two).rem_euclid(1.0), step1.min(0.45));
            let x = one * (1.0 - p.mix) + two * p.mix + sub + breath;
            frame[c] += filters[c].run(x).0 * level * gain;
        }
    }
    let _ = level;
}
