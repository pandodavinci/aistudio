//! One hit of the drum machine: sines that fall in pitch, filtered noise, and square waves out of
//! tune with each other for metal.

use crate::samples::Bank;
use crate::{Filter, Noise, Played, RATE};
use std::f32::consts::TAU;
use studio_core::sound::{DRUM_PIECES, drum_piece};
use studio_core::{DrumKit, DrumPiece};

fn settings(n: &Played, kit: &DrumKit) -> (u8, DrumPiece) {
    let pitch = drum_piece(n.pitch);
    let name = DRUM_PIECES.iter().find(|(p, _)| *p == pitch).map_or("kick", |(_, n)| n);
    (pitch, kit.piece(name))
}

/// Seconds to fade by 60 dB with decay 1.
fn fade(piece: u8) -> f32 {
    match piece {
        36 => 0.55,
        38 => 0.32,
        39 => 0.35,
        37 => 0.07,
        42 => 0.09,
        46 => 0.6,
        45 => 0.6,
        47 => 0.5,
        50 => 0.42,
        49 => 2.2,
        51 => 1.5,
        _ => 0.45,
    }
}

/// The sample this hit plays, if any.
fn sample<'a>(n: &Played, kit: &DrumKit, bank: &'a Bank) -> Option<&'a [[f32; 2]]> {
    let pitch = drum_piece(n.pitch);
    let name = DRUM_PIECES.iter().find(|(p, _)| *p == pitch)?.1;
    bank.get(kit.samples.get(name)?).map(|s| s.as_slice())
}

/// One hit of a sample: tuned by its speed, shortened by `decay` below 1.
fn play_sample(x: &[[f32; 2]], n: &Played, p: &DrumPiece, out: &mut [[f32; 2]]) {
    let speed = 2f32.powf(p.tune / 12.0);
    let gain = p.level * (n.velocity as f32 / 127.0).powf(1.4);
    let whole = x.len() as f32 / speed;
    let fade = whole * p.decay.min(1.0);
    let count = out.len();
    for (i, frame) in out.iter_mut().enumerate() {
        let at = i as f32 * speed;
        let k = at as usize;
        if k + 1 >= x.len() {
            break;
        }
        let t = at - k as f32;
        let mut g = gain * ((count - i) as f32 / 190.0).min(1.0);
        if p.decay < 0.99 {
            g *= (-5.0 * i as f32 / fade).exp();
        }
        for c in 0..2 {
            frame[c] += (x[k][c] * (1.0 - t) + x[k + 1][c] * t) * g;
        }
    }
}

pub fn length(n: &Played, kit: &DrumKit, bank: &Bank) -> f64 {
    let (piece, p) = settings(n, kit);
    if let Some(x) = sample(n, kit, bank) {
        return (x.len() as f64 / RATE as f64 / 2f64.powf(p.tune as f64 / 12.0)).min(n.end - n.start + 0.02);
    }
    ((fade(piece) * p.decay * 1.3 + 0.05) as f64).min(n.end - n.start + 0.02)
}

pub fn play(n: &Played, kit: &DrumKit, bank: &Bank, out: &mut [[f32; 2]]) {
    let (piece, p) = settings(n, kit);
    if let Some(x) = sample(n, kit, bank) {
        return play_sample(x, n, &p, out);
    }
    let tune = 2f32.powf(p.tune / 12.0);
    let time = fade(piece) * p.decay;
    let gain = p.level * (n.velocity as f32 / 127.0).powf(1.4);
    let pan: f32 = match piece {
        42 | 46 => 0.15,
        45 => -0.25,
        50 => 0.25,
        49 => -0.3,
        51 => 0.3,
        _ => 0.0,
    };
    let sides = [(1.0 - pan).min(1.0) * gain, (1.0 + pan).min(1.0) * gain];
    let mut noise = Noise(0x1234_5677 ^ ((piece as u32) << 12) ^ (n.start * 1000.0) as u32 | 1);
    let (mut f1, mut f2) = (Filter::default(), Filter::default());
    let (mut ph, mut metal) = ([0.0f32; 2], [0.0f32; 6]);
    // The first samples ramp in, the last ones out: no clicks.
    let (count, edge) = (out.len(), 0.004 * RATE);
    // Out-of-tune squares, the classic analogue cymbal.
    let mut ring = |tune: f32| {
        const HZ: [f32; 6] = [205.3, 304.4, 369.6, 522.7, 540.0, 800.0];
        let mut x = 0.0;
        for (p, hz) in metal.iter_mut().zip(HZ) {
            *p = (*p + hz * 1.6 * tune / RATE).fract();
            x += if *p < 0.5 { 1.0 } else { -1.0 };
        }
        x / 6.0
    };
    match piece {
        36 | 45 | 47 | 50 => {}
        38 => f1.set(1800.0 * tune, 0.1),
        39 => f1.set(1150.0 * tune, 0.55),
        37 => f1.set(1700.0 * tune, 0.6),
        56 => f1.set(900.0 * tune, 0.5),
        _ => {
            f1.set(7200.0 * tune, 0.2);
            f2.set(5200.0 * tune, 0.1);
        }
    }
    for (i, frame) in out.iter_mut().enumerate() {
        let t = i as f32 / RATE;
        let body = (-6.9 * t / time).exp();
        let mut sine = |k: usize, hz: f32| {
            ph[k] = (ph[k] + hz * tune / RATE).fract();
            (ph[k] * TAU).sin()
        };
        let x = match piece {
            36 => {
                let hz = 47.0 + (60.0 + 220.0 * kit.punch) * (-t * (28.0 + 30.0 * kit.punch)).exp();
                let click = noise.next() * kit.punch * 0.5 * (-t * 400.0).exp();
                0.85 * sine(0, hz) * body + click
            }
            45 | 47 | 50 => {
                let hz = match piece { 45 => 95.0, 47 => 135.0, _ => 185.0 };
                0.65 * sine(0, hz * (1.0 + (0.3 + kit.punch) * (-t * 22.0).exp())) * body + noise.next() * 0.05 * (-t * 60.0).exp()
            }
            38 => {
                let shell = (sine(0, 185.0) + 0.6 * sine(1, 331.0)) * (-t * 28.0 / p.decay).exp();
                shell * 0.5 * (1.1 - kit.snap * 0.6) + f1.run(noise.next()).2 * (0.25 + 0.6 * kit.snap) * body
            }
            39 => {
                // Several hands: three short bursts, then the room.
                let burst = if t < 0.03 { (-(t % 0.01) * 250.0).exp() } else { body };
                f1.run(noise.next()).1 * 1.1 * burst
            }
            37 => (f1.run(noise.next()).1 * 0.5 + sine(0, 820.0) * 0.5) * body,
            56 => {
                let (a, b) = (sine(0, 560.0).signum(), sine(1, 845.0).signum());
                f1.run((a + b) * 0.5).1 * 0.5 * (0.6 * (-t * 40.0).exp() + 0.4 * body)
            }
            51 => f1.run(ring(tune)).2 * 0.55 * body + f2.run(noise.next()).2 * 0.06 * body + sine(0, 2950.0) * 0.08 * (-t * 6.0).exp(),
            49 => (f2.run(ring(tune)).2 * 0.5 + f1.run(noise.next()).2 * 0.35) * body,
            _ => (f1.run(ring(tune)).2 * 0.9 + f2.run(noise.next()).2 * 0.22) * body,
        };
        let x = x * (i as f32 / 24.0).min(1.0) * ((count - i) as f32 / edge).min(1.0);
        frame[0] += x * sides[0];
        frame[1] += x * sides[1];
    }
}
