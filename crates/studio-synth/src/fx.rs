//! Effects on a whole track. Amount 0 = untouched.

use crate::RATE;
use std::f32::consts::TAU;

type Stereo = [[f32; 2]];

pub fn drive(out: &mut Stereo, amount: f32) {
    if amount <= 0.0 {
        return;
    }
    let push = 1.0 + amount * amount * 14.0;
    // Quiet parts come up, loud ones stay where they were.
    let back = 0.9 / (push * 0.6).tanh() * 0.6;
    for s in out.iter_mut().flatten() {
        *s = (*s * push).tanh() * back;
    }
}

pub fn low_pass(out: &mut Stereo, hz: f32) {
    if hz >= 15_900.0 {
        return;
    }
    let mut f = [crate::Filter::default(); 2];
    f.iter_mut().for_each(|f| f.set(hz, 0.3));
    for frame in out {
        for c in 0..2 {
            frame[c] = f[c].run(frame[c]).0;
        }
    }
}

/// A line of the past `max` samples.
pub(crate) struct Line {
    buf: Vec<f32>,
    at: usize,
}

impl Line {
    pub fn new(max: usize) -> Self {
        Self { buf: vec![0.0; max.max(2)], at: 0 }
    }
    pub fn push(&mut self, x: f32) {
        self.buf[self.at] = x;
        self.at = (self.at + 1) % self.buf.len();
    }
    /// `ago` samples before the next push, fractions included. At least 1.
    pub fn read(&self, ago: f32) -> f32 {
        let n = self.buf.len();
        let (whole, f) = (ago as usize, ago.fract());
        let get = |a: usize| self.buf[(self.at + 2 * n - a.clamp(1, n)) % n];
        get(whole) * (1.0 - f) + get(whole + 1) * f
    }
}

pub fn chorus(out: &mut Stereo, amount: f32) {
    if amount <= 0.0 {
        return;
    }
    let mut lines = [Line::new(2000), Line::new(2000)];
    for (i, frame) in out.iter_mut().enumerate() {
        for c in 0..2 {
            // The sides move against each other.
            let lfo = (TAU * 0.7 * i as f32 / RATE + c as f32 * 1.6).sin();
            let wet = lines[c].read(0.012 * RATE + 0.004 * RATE * lfo);
            lines[c].push(frame[c]);
            frame[c] = frame[c] * (1.0 - 0.3 * amount) + wet * 0.7 * amount;
        }
    }
}

/// Echoes that go from side to side, `time` seconds apart.
pub fn delay(out: &mut Stereo, amount: f32, time: f32) {
    if amount <= 0.0 {
        return;
    }
    let len = (time.clamp(0.03, 2.0) * RATE) as usize;
    let mut lines = [Line::new(len), Line::new(len)];
    let mut dull = [0.0f32; 2];
    let feedback = 0.25 + 0.35 * amount;
    for frame in out {
        let echo = [lines[0].read(len as f32), lines[1].read(len as f32)];
        for c in 0..2 {
            // Each echo is duller than the last.
            dull[c] += (echo[c] - dull[c]) * 0.35;
        }
        lines[0].push((frame[0] + frame[1]) * 0.5 + dull[1] * feedback);
        lines[1].push(dull[0]);
        for c in 0..2 {
            frame[c] += echo[c] * amount * 0.6;
        }
    }
}

/// One side of a reverb: eight combs and four all-passes (Freeverb).
pub(crate) struct ReverbSide {
    combs: Vec<(Vec<f32>, usize, f32)>,
    passes: Vec<(Vec<f32>, usize)>,
    /// How long it rings, below 1.
    pub room: f32,
}

impl ReverbSide {
    pub fn new(side: usize) -> Self {
        const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        const PASSES: [usize; 4] = [556, 441, 341, 225];
        // The sides differ a little: that makes the room wide.
        let size = |n: &usize| ((n + side * 23) as f32 * RATE / 44_100.0) as usize;
        Self {
            combs: COMBS.iter().map(|n| (vec![0.0; size(n)], 0, 0.0)).collect(),
            passes: PASSES.iter().map(|n| (vec![0.0; size(n)], 0)).collect(),
            room: 0.84,
        }
    }

    pub fn run(&mut self, x: f32) -> f32 {
        let x = x * 0.03;
        let mut sum = 0.0;
        for (buf, at, dull) in &mut self.combs {
            let y = buf[*at];
            *dull = y * 0.75 + *dull * 0.25;
            // The tiny offset keeps silence from becoming slow denormal numbers.
            buf[*at] = x + *dull * self.room + 1e-20;
            *at = (*at + 1) % buf.len();
            sum += y;
        }
        for (buf, at) in &mut self.passes {
            let y = buf[*at];
            buf[*at] = sum + y * 0.5;
            *at = (*at + 1) % buf.len();
            sum = y - sum;
        }
        sum
    }
}

pub fn reverb(out: &mut Stereo, amount: f32) {
    if amount <= 0.0 {
        return;
    }
    let mono: Vec<f32> = out.iter().map(|f| (f[0] + f[1]) * 0.5).collect();
    let wet: Vec<Vec<f32>> = std::thread::scope(|scope| {
        let sides: Vec<_> = (0..2)
            .map(|side| {
                let mono = &mono;
                scope.spawn(move || {
                    let mut r = ReverbSide::new(side);
                    r.room = 0.78 + 0.18 * amount;
                    mono.iter().map(|x| r.run(*x)).collect()
                })
            })
            .collect();
        sides.into_iter().map(|s| s.join().unwrap()).collect()
    });
    for (i, frame) in out.iter_mut().enumerate() {
        for c in 0..2 {
            frame[c] = frame[c] * (1.0 - 0.35 * amount) + wet[c][i] * amount * 1.5;
        }
    }
}
