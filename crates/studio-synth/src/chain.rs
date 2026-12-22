//! The effects of a track, sample by sample: the player runs them live and the export runs the very
//! same code, so both sound alike. Low cut → EQ → compressor → warmth → width → echo → reverb.

use crate::RATE;
use crate::fx::{Line, ReverbSide};
use std::f32::consts::TAU;
use studio_core::Fx;

/// Far below hearing. Added to what a filter remembers, so that silence does not become denormal
/// numbers, which are very slow to calculate with.
const TINY: f32 = 1e-20;

/// A second-order filter (R. Bristow-Johnson's cookbook).
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    /// Two past values per side.
    z: [[f32; 2]; 2],
    on: bool,
}

enum Shape {
    LowCut,
    HighCut,
    LowShelf,
    Bell,
    HighShelf,
}

impl Biquad {
    fn set(&mut self, shape: Shape, hz: f32, db: f32) {
        self.on = match shape {
            Shape::LowCut => hz > 21.0,
            Shape::HighCut => hz < 19_500.0,
            _ => db.abs() > 0.05,
        };
        let w = TAU * hz.min(RATE * 0.45) / RATE;
        let (sin, cos) = w.sin_cos();
        let q = match shape { Shape::Bell => 0.9, _ => std::f32::consts::FRAC_1_SQRT_2 };
        let alpha = sin / (2.0 * q);
        let g = 10f32.powf(db / 40.0);
        let (b, a) = match shape {
            Shape::LowCut => ([(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha]),
            Shape::HighCut => ([(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha]),
            Shape::Bell => ([1.0 + alpha * g, -2.0 * cos, 1.0 - alpha * g], [1.0 + alpha / g, -2.0 * cos, 1.0 - alpha / g]),
            Shape::LowShelf | Shape::HighShelf => {
                let s = 2.0 * g.sqrt() * alpha;
                let c = if matches!(shape, Shape::LowShelf) { cos } else { -cos };
                let sign = if matches!(shape, Shape::LowShelf) { 1.0 } else { -1.0 };
                (
                    [g * ((g + 1.0) - (g - 1.0) * c + s), sign * 2.0 * g * ((g - 1.0) - (g + 1.0) * c), g * ((g + 1.0) - (g - 1.0) * c - s)],
                    [(g + 1.0) + (g - 1.0) * c + s, sign * -2.0 * ((g - 1.0) + (g + 1.0) * c), (g + 1.0) + (g - 1.0) * c - s],
                )
            }
        };
        self.b = b.map(|x| x / a[0]);
        self.a = [a[1] / a[0], a[2] / a[0]];
    }

    fn run(&mut self, frame: &mut [f32; 2]) {
        for (x, z) in frame.iter_mut().zip(&mut self.z) {
            let y = self.b[0] * *x + z[0];
            z[0] = self.b[1] * *x - self.a[0] * y + z[1];
            z[1] = self.b[2] * *x - self.a[1] * y + TINY;
            *x = y;
        }
    }

    /// Gain at a frequency, in dB.
    fn db_at(&self, hz: f32) -> f32 {
        if !self.on {
            return 0.0;
        }
        let w = TAU * hz / RATE;
        let at = |c0: f32, c1: f32, c2: f32| (c0 + c1 * w.cos() + c2 * (2.0 * w).cos()).hypot(c1 * w.sin() + c2 * (2.0 * w).sin());
        20.0 * (at(self.b[0], self.b[1], self.b[2]) / at(1.0, self.a[0], self.a[1]).max(1e-9)).max(1e-6).log10()
    }
}

fn eq(fx: &Fx, filters: &mut [Biquad; 5]) {
    filters[0].set(Shape::LowCut, fx.low_cut, 0.0);
    filters[1].set(Shape::LowShelf, 180.0, fx.low);
    filters[2].set(Shape::Bell, fx.mid_hz, fx.mid);
    filters[3].set(Shape::HighShelf, 5000.0, fx.high);
    filters[4].set(Shape::HighCut, fx.high_cut, 0.0);
}

/// What the EQ does at a frequency, in dB: for drawing its curve.
pub fn eq_curve(fx: &Fx, hz: &[f32]) -> Vec<f32> {
    let mut filters = [Biquad::default(); 5];
    eq(fx, &mut filters);
    hz.iter().map(|h| filters.iter().map(|f| f.db_at(*h)).sum()).collect()
}

/// Untouched up to 0.7, then rounded off: never past 0.98.
fn rounded(y: f32) -> f32 {
    let over = y.abs() - 0.7;
    if over > 0.0 { y.signum() * (0.7 + 0.28 * (over / 0.28).tanh()) } else { y }
}

/// Longest echo, in seconds.
const MAX_ECHO: f32 = 4.0;

pub struct Chain {
    fx: Fx,
    beat: f64,
    filters: [Biquad; 5],
    /// Compressor: the level it follows, in dB of reduction.
    reduction: f32,
    attack: f32,
    release: f32,
    makeup: f32,
    level: f32,
    /// What the warmth adds below hearing is taken out again.
    dc: [f32; 2],
    echo: [Line; 2],
    echo_dull: [f32; 2],
    echo_len: f32,
    rooms: [ReverbSide; 2],
}

impl Chain {
    pub fn new(fx: &Fx, beat: f64) -> Self {
        let line = || Line::new((MAX_ECHO * RATE) as usize + 2);
        let mut c = Self {
            fx: *fx,
            beat,
            filters: Default::default(),
            reduction: 0.0,
            attack: 0.0,
            release: 0.0,
            makeup: 1.0,
            level: 1.0,
            dc: [0.0; 2],
            echo: [line(), line()],
            echo_dull: [0.0; 2],
            echo_len: RATE,
            rooms: [ReverbSide::new(0), ReverbSide::new(1)],
        };
        c.set(fx, beat);
        c
    }

    /// New settings; what is still sounding goes on. `beat`: seconds.
    pub fn set(&mut self, fx: &Fx, beat: f64) {
        (self.fx, self.beat) = (*fx, beat);
        eq(fx, &mut self.filters);
        let speed = |ms: f32| 1.0 - (-1.0 / (ms * 0.001 * RATE)).exp();
        (self.attack, self.release) = (speed(fx.attack), speed(fx.release));
        // What a usual loud moment (-12 dB) loses comes back, so that the track stays about as loud.
        let lost = (-12.0 - fx.threshold).max(0.0) * (1.0 - 1.0 / fx.ratio);
        self.makeup = 10f32.powf(lost / 20.0);
        self.level = 10f32.powf(fx.level / 20.0);
        self.echo_len = (fx.echo_beats * beat as f32).clamp(0.02, MAX_ECHO) * RATE;
        for r in &mut self.rooms {
            r.room = 0.72 + 0.25 * fx.reverb_size;
        }
    }

    pub fn has(&self, fx: &Fx, beat: f64) -> bool {
        self.fx == *fx && self.beat == beat
    }

    pub fn run(&mut self, mut f: [f32; 2]) -> [f32; 2] {
        let fx = &self.fx;
        for b in self.filters.iter_mut().filter(|b| b.on) {
            b.run(&mut f);
        }
        if fx.threshold < -0.1 && fx.ratio > 1.01 {
            let level = 20.0 * f[0].abs().max(f[1].abs()).max(1e-6).log10();
            // A soft knee, 6 dB wide.
            let over = level - fx.threshold;
            let over = if over <= -3.0 { 0.0 } else if over >= 3.0 { over } else { (over + 3.0) * (over + 3.0) / 12.0 };
            let want = over * (1.0 - 1.0 / fx.ratio);
            self.reduction += (want - self.reduction) * if want > self.reduction { self.attack } else { self.release } + TINY;
            let gain = 10f32.powf(-self.reduction / 20.0) * self.makeup;
            // Attacks that slip through a slow compressor are lifted too: rounded off near full level.
            f = f.map(|x| rounded(x * gain));
        }
        if fx.warmth > 0.001 {
            // Tape-like: bends one side of the wave a little more (even overtones), rounds off peaks.
            let push = 1.0 + 5.0 * fx.warmth * fx.warmth;
            let lean = 0.25 * fx.warmth;
            let level = 1.0 / (push * 0.95 * (1.0 - lean.tanh().powi(2)).sqrt());
            for (x, dc) in f.iter_mut().zip(&mut self.dc) {
                let y = ((*x * push + lean).tanh() - lean.tanh()) * level;
                *dc += (y - *dc) * 0.0005 + TINY;
                *x = y - *dc;
            }
        }
        if (fx.width - 1.0).abs() > 0.005 {
            let (mid, side) = ((f[0] + f[1]) * 0.5, (f[0] - f[1]) * 0.5 * fx.width);
            f = [mid + side, mid - side];
        }
        if fx.echo > 0.001 {
            let heard = [self.echo[0].read(self.echo_len), self.echo[1].read(self.echo_len)];
            for c in 0..2 {
                // Each echo is duller than the last.
                self.echo_dull[c] += (heard[c] - self.echo_dull[c]) * 0.4 + TINY;
                self.echo[c].push(f[c] + self.echo_dull[1 - c] * fx.echo_repeat + TINY);
            }
            f = [f[0] + heard[0] * fx.echo * 0.8, f[1] + heard[1] * fx.echo * 0.8];
        }
        if fx.reverb > 0.001 {
            let mono = (f[0] + f[1]) * 0.5;
            for c in 0..2 {
                f[c] = f[c] * (1.0 - 0.3 * fx.reverb) + self.rooms[c].run(mono) * fx.reverb * 1.5;
            }
        }
        if fx.level.abs() > 0.05 {
            f = f.map(|x| rounded(x * self.level));
        }
        f
    }
}

/// Run a whole track through its effects.
pub fn apply(audio: &mut [[f32; 2]], fx: &Fx, beat: f64) {
    if !fx.is_heard() {
        return;
    }
    let mut chain = Chain::new(fx, beat);
    for f in audio {
        *f = chain.run(*f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn sine(hz: f32, level: f32, secs: f32) -> Vec<[f32; 2]> {
        (0..(secs * RATE) as usize).map(|i| [level * (2.0 * PI * hz * i as f32 / RATE).sin(); 2]).collect()
    }
    fn rms_db(x: &[[f32; 2]]) -> f32 {
        20.0 * (x.iter().map(|f| f[0] * f[0]).sum::<f32>() / x.len() as f32).sqrt().max(1e-9).log10()
    }
    /// Change of level of a tone, after things have settled.
    fn change(hz: f32, level: f32, fx: &Fx) -> f32 {
        let dry = sine(hz, level, 1.0);
        let mut wet = dry.clone();
        apply(&mut wet, fx, 0.5);
        rms_db(&wet[24_000..]) - rms_db(&dry[24_000..])
    }
    fn fx(f: impl FnOnce(&mut Fx)) -> Fx {
        let mut x = Fx::default();
        f(&mut x);
        x
    }

    #[test]
    fn off_changes_nothing() {
        let dry = sine(440.0, 0.5, 0.2);
        let mut wet = dry.clone();
        apply(&mut wet, &Fx::default(), 0.5);
        assert!(wet == dry && !Fx::default().is_heard());
        let mut chain = Chain::new(&Fx::default(), 0.5);
        assert!(dry.iter().all(|f| chain.run(*f) == *f));
        assert!(!fx(|f| f.mid_hz = 500.0).is_heard(), "a frequency without a gain is not an effect");
    }

    #[test]
    fn silence_stays_fast() {
        // Every filter and follower, then minutes of nothing: no state may end up denormal.
        let all = fx(|f| (f.low_cut, f.low, f.mid, f.high, f.threshold, f.ratio, f.warmth, f.echo) = (80.0, 3.0, 3.0, 3.0, -30.0, 4.0, 0.5, 0.5));
        let mut c = Chain::new(&all, 0.5);
        for f in sine(200.0, 0.5, 0.2).into_iter().chain(std::iter::repeat_n([0.0; 2], 60 * 48_000)) {
            c.run(f);
        }
        let mut states: Vec<f32> = c.filters.iter().filter(|b| b.on).flat_map(|b| b.z.into_iter().flatten()).collect();
        states.extend([c.reduction, c.dc[0], c.dc[1], c.echo_dull[0], c.echo_dull[1]]);
        assert!(states.iter().all(|x| !x.is_subnormal() && x.abs() < 1e-6), "{states:?}");
    }

    #[test]
    fn the_eq_does_what_its_curve_says() {
        let e = fx(|f| (f.low, f.mid, f.mid_hz, f.high, f.low_cut) = (6.0, -8.0, 1000.0, 5.0, 60.0));
        for hz in [30.0, 60.0, 120.0, 400.0, 1000.0, 3000.0, 12_000.0] {
            let (heard, drawn) = (change(hz, 0.1, &e), eq_curve(&e, &[hz])[0]);
            assert!((heard - drawn).abs() < 0.3, "{hz} Hz: {heard:.1} dB heard, {drawn:.1} drawn");
        }
        assert!((eq_curve(&fx(|f| f.low = 6.0), &[30.0])[0] - 6.0).abs() < 0.3);
        assert!((eq_curve(&fx(|f| f.high = -9.0), &[15_000.0])[0] + 9.0).abs() < 0.3);
        assert!((eq_curve(&fx(|f| (f.mid, f.mid_hz) = (4.0, 700.0)), &[700.0])[0] - 4.0).abs() < 0.05);
        assert!(eq_curve(&fx(|f| f.low_cut = 200.0), &[50.0])[0] < -20.0);
    }

    #[test]
    fn the_compressor_brings_loud_and_quiet_together() {
        let c = fx(|f| (f.threshold, f.ratio) = (-24.0, 4.0));
        let (loud, quiet) = (change(300.0, 0.7, &c), change(300.0, 0.03, &c));
        assert!(change(300.0, 0.25, &c).abs() < 3.0, "a usual level stays: {:.1} dB", change(300.0, 0.25, &c));
        // The first moments of a hit, before a slow attack acts, never pass full level.
        let mut hit = sine(80.0, 0.95, 0.1);
        apply(&mut hit, &fx(|f| (f.threshold, f.ratio, f.attack) = (-40.0, 10.0, 80.0)), 0.5);
        assert!(hit.iter().flatten().all(|x| x.abs() < 1.0));
        assert!(quiet - loud > 10.0, "loud {loud:.1} dB, quiet {quiet:.1} dB");
    }

    #[test]
    fn warmth_adds_overtones_at_the_same_level() {
        let w = fx(|f| f.warmth = 0.6);
        assert!(change(200.0, 0.3, &w).abs() < 3.0, "{}", change(200.0, 0.3, &w));
        let mut x = sine(200.0, 0.4, 1.0);
        apply(&mut x, &w, 0.5);
        let level = |hz: f32| {
            let (s, c) = x[24_000..].iter().enumerate().fold((0.0, 0.0), |(s, c), (i, f)| {
                let a = 2.0 * PI * hz * i as f32 / RATE;
                (s + f[0] * a.sin(), c + f[0] * a.cos())
            });
            s.hypot(c)
        };
        assert!(level(400.0) > 0.01 * level(200.0) && level(600.0) > 0.01 * level(200.0));
        assert!(x.iter().map(|f| f[0]).sum::<f32>().abs() / (x.len() as f32) < 0.02, "no offset");
    }

    #[test]
    fn echo_keeps_time_and_reverb_rings_on() {
        let mut click = vec![[0.0f32; 2]; 96_000];
        click[0] = [0.8; 2];
        let mut e = click.clone();
        apply(&mut e, &fx(|f| (f.echo, f.echo_beats, f.echo_repeat) = (0.5, 1.0, 0.5)), 0.5);
        let at = (1..96_000).max_by(|a, b| e[*a][0].total_cmp(&e[*b][0])).unwrap();
        assert!((at as i32 - 24_000).abs() <= 1, "a beat later: {at}");
        assert!(e[48_000 - 50..48_000 + 50].iter().any(|f| f[0] > 0.01), "and again");
        let mut r = click.clone();
        apply(&mut r, &fx(|f| (f.reverb, f.reverb_size) = (0.5, 0.8)), 0.5);
        assert!(rms_db(&r[30_000..40_000]) > -75.0 && r.iter().flatten().all(|x| x.abs() < 1.0));
        // Nothing explodes at the extremes.
        for (name, preset) in Fx::presets().into_iter().chain(Fx::master_presets()) {
            let mut x = sine(110.0, 0.8, 1.0);
            apply(&mut x, &preset, 0.5);
            let peak = x.iter().flatten().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!((0.05..2.5).contains(&peak), "{name}: {peak}");
            assert_eq!(preset.clamped(), preset, "{name}");
        }
    }
}
