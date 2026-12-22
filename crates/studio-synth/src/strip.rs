//! A channel strip: a track's effects, volume and pan, and how they change over the song. The player
//! runs one per track (and one for the whole mix) live; the export runs the very same.

use crate::RATE;
use crate::chain::Chain;
use studio_core::{Automation, Beats, Fx, TrackMix, sound::Param};

/// Frames between two looks at the curves: 1.3 ms.
const BLOCK: u64 = 64;

/// One curve, ready to be read by position.
struct Line {
    param: Target,
    /// (source frame, value), in order.
    points: Vec<(f64, f32)>,
}

#[derive(Clone, Copy)]
enum Target {
    Volume,
    Pan,
    Effect(&'static Param<Fx>),
}

impl Line {
    fn at(&self, frame: f64) -> f32 {
        let i = self.points.partition_point(|p| p.0 <= frame);
        let (Some(a), Some(b)) = (i.checked_sub(1).map(|i| self.points[i]), self.points.get(i)) else {
            // Before the first point its value, after the last one that.
            return self.points[i.saturating_sub(1).min(self.points.len() - 1)].1;
        };
        let t = ((frame - a.0) / (b.0 - a.0).max(1e-9)) as f32;
        match self.param {
            // Frequencies and times move by ratio, as they are heard.
            Target::Effect(p) if p.log => p.value(p.position(a.1) + (p.position(b.1) - p.position(a.1)) * t),
            _ => a.1 + (b.1 - a.1) * t,
        }
    }
}

pub struct Strip {
    mix: TrackMix,
    /// Not muted, and solo if any track is.
    heard: bool,
    beat: f64,
    lines: Vec<Line>,
    chain: Option<Box<Chain>>,
    /// Where the gains are, and where they are going: faders never jump.
    gains: [f32; 2],
    goal: [f32; 2],
    block: u64,
    fresh: bool,
}

/// What a strip is set to: everything that needs memory is made here, outside of the audio thread.
pub struct Settings {
    mix: TrackMix,
    heard: bool,
    beat: f64,
    lines: Vec<Line>,
    effects: bool,
    chain: Option<Box<Chain>>,
}

impl Settings {
    /// `automation`: of this track only.
    pub fn new(mix: &TrackMix, heard: bool, automation: &[Automation], grid: &Beats) -> Self {
        Self::update(mix, heard, automation, grid, false)
    }

    /// `has_effects`: the strip these are for has its effects already, no need to make new ones
    /// (they come with seconds of memory).
    pub fn update(mix: &TrackMix, heard: bool, automation: &[Automation], grid: &Beats, has_effects: bool) -> Self {
        let lines: Vec<Line> = automation
            .iter()
            .filter(|a| !a.points.is_empty())
            .filter_map(|a| {
                let param = match a.param.as_str() {
                    "volume" => Target::Volume,
                    "pan" => Target::Pan,
                    key => Target::Effect(Fx::PARAMS.iter().find(|p| p.key == key)?),
                };
                Some(Line { param, points: a.points.iter().map(|(beat, v)| (grid.secs(*beat) * RATE as f64, *v)).collect() })
            })
            .collect();
        let beat = 60.0 / grid.bpm;
        let effects = mix.fx.is_heard() || lines.iter().any(|l| matches!(l.param, Target::Effect(_)));
        Self { mix: *mix, heard, beat, effects, chain: (effects && !has_effects).then(|| Box::new(Chain::new(&mix.fx, beat))), lines }
    }
}

impl Strip {
    pub fn new(s: Settings) -> Self {
        let mut strip = Self { mix: s.mix, heard: s.heard, beat: s.beat, lines: s.lines, chain: s.chain, gains: [0.0; 2], goal: [0.0; 2], block: u64::MAX, fresh: true };
        strip.look(0.0);
        strip
    }

    /// New settings; echoes and rooms that still ring go on. Returns what is no longer needed, to
    /// be freed outside of the audio thread.
    pub fn set(&mut self, mut s: Settings) -> Settings {
        std::mem::swap(&mut self.lines, &mut s.lines);
        std::mem::swap(&mut self.mix, &mut s.mix);
        (self.heard, self.beat) = (s.heard, s.beat);
        if !s.effects {
            std::mem::swap(&mut self.chain, &mut s.chain);
        } else if let Some(now) = &mut self.chain {
            if !now.has(&self.mix.fx, self.beat) {
                now.set(&self.mix.fx, self.beat);
            }
        } else {
            self.chain = s.chain.take();
        }
        self.block = u64::MAX;
        s
    }

    fn look(&mut self, frame: f64) {
        let mut m = self.mix;
        let mut effects = false;
        for l in &self.lines {
            let v = l.at(frame);
            match l.param {
                Target::Volume => m.volume = v,
                Target::Pan => m.pan = v,
                Target::Effect(p) => {
                    *(p.get_mut)(&mut m.fx) = v;
                    effects = true;
                }
            }
        }
        if effects && let Some(c) = &mut self.chain && !c.has(&m.fx, self.beat) {
            c.set(&m.fx, self.beat);
        }
        self.goal = if self.heard { m.gains() } else { [0.0; 2] };
        if std::mem::take(&mut self.fresh) {
            self.gains = self.goal;
        }
    }

    /// One frame of the track, at a position in the song.
    pub fn run(&mut self, x: [f32; 2], frame: f64) -> [f32; 2] {
        let block = frame as u64 / BLOCK;
        if block != self.block {
            self.block = block;
            self.look((block * BLOCK) as f64);
        }
        // About 5 ms from one value to another.
        for (g, goal) in self.gains.iter_mut().zip(self.goal) {
            let d = goal - *g;
            *g = if d.abs() < 1e-5 { goal } else { *g + d * 0.004 };
        }
        // Also when nothing is heard: an echo that stood still meanwhile would burst out later.
        let y = match &mut self.chain {
            Some(c) => c.run(x),
            None => x,
        };
        if self.gains == [0.0; 2] {
            return [0.0; 2];
        }
        [y[0] * self.gains[0], y[1] * self.gains[1]]
    }

    pub fn has_effects(&self) -> bool {
        self.chain.is_some()
    }

    /// Nothing comes out before the settings change, and no effect has to be kept going: `run` can be skipped.
    pub fn is_silent(&self) -> bool {
        !self.heard && self.gains == [0.0; 2] && self.chain.is_none()
    }
}

/// Run a whole track through its strip.
pub fn apply(audio: &mut [[f32; 2]], settings: Settings) {
    let mut strip = Strip::new(settings);
    for (i, f) in audio.iter_mut().enumerate() {
        *f = strip.run(*f, i as f64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: Beats = Beats { bpm: 120.0, first: 0.0, per_bar: 4 };

    fn line(param: &str, points: &[(f64, f32)]) -> Automation {
        Automation { track: "t".into(), param: param.into(), points: points.to_vec() }
    }
    fn play(mix: TrackMix, lines: &[Automation], secs: f64) -> Vec<[f32; 2]> {
        let mut x: Vec<[f32; 2]> = (0..(secs * 48_000.0) as usize).map(|i| [(i as f32 * 0.3).sin() * 0.5; 2]).collect();
        apply(&mut x, Settings::new(&mix, true, lines, &GRID));
        x
    }
    fn level(x: &[[f32; 2]], at: f64) -> [f32; 2] {
        let i = (at * 48_000.0) as usize;
        std::array::from_fn(|c| x[i..i + 600].iter().fold(0.0f32, |m, f| m.max(f[c].abs())) / 0.5)
    }

    #[test]
    fn volume_and_pan_follow_their_curves() {
        // Up from silence over two seconds (4 beats), then to the right.
        let x = play(TrackMix::default(), &[line("volume", &[(0.0, 0.0), (4.0, 1.0)]), line("pan", &[(6.0, 0.0), (6.0, 1.0)])], 4.0);
        for (at, want) in [(0.5, 0.25), (1.0, 0.5), (1.5, 0.75), (2.5, 1.0)] {
            assert!((level(&x, at)[0] - want).abs() < 0.02, "{at}: {:?}", level(&x, at));
        }
        assert!(level(&x, 3.5)[0] < 0.001 && level(&x, 3.5)[1] > 0.99);
        // No clicks: no step larger than the tone itself makes.
        let step = x.windows(2).map(|w| (w[1][0] - w[0][0]).abs()).fold(0.0, f32::max);
        assert!(step < 0.16, "{step}");
    }

    #[test]
    fn a_filter_opens() {
        // The tone is at 2300 Hz: under a filter from 200 to 20000 Hz it appears.
        let x = play(TrackMix::default(), &[line("high_cut", &[(0.0, 200.0), (4.0, 20_000.0)])], 3.0);
        let (closed, open) = (level(&x, 0.1)[0], level(&x, 2.5)[0]);
        assert!(closed < 0.05 && open > 0.95, "{closed} {open}");
    }

    #[test]
    fn an_echo_does_not_wait_for_the_fader_to_come_back() {
        // A click, then the fader is down from 0.05 to 3 s: its echoes are long over when it is up again.
        let mix = TrackMix { fx: Fx { echo: 1.0, echo_beats: 1.0, echo_repeat: 0.3, ..Default::default() }, ..Default::default() };
        let mut x = vec![[0.0f32; 2]; 4 * 48_000];
        x[0] = [0.9; 2];
        apply(&mut x, Settings::new(&mix, true, &[line("volume", &[(0.0, 1.0), (0.1, 0.0), (6.0, 0.0), (6.0, 1.0)])], &GRID));
        assert!(level(&x, 0.5)[0] < 1e-4);
        assert!(x[3 * 48_000..].iter().flatten().all(|s| s.abs() < 0.01));
        // Muted by hand it is the same, so the player may not skip such a track.
        let mut s = Strip::new(Settings::new(&mix, false, &[], &GRID));
        s.run([1.0; 2], 0.0);
        assert!(!s.is_silent());
    }

    #[test]
    fn muted_tracks_are_silent_and_faders_do_not_jump() {
        let mut s = Strip::new(Settings::new(&TrackMix::default(), true, &[], &GRID));
        assert_eq!(s.run([1.0; 2], 0.0), [1.0; 2]);
        s.set(Settings::new(&TrackMix { mute: true, ..Default::default() }, false, &[], &GRID));
        let first = s.run([1.0; 2], 1.0)[0];
        assert!(first > 0.9);
        for i in 0..20_000 {
            s.run([1.0; 2], i as f64);
        }
        assert!(s.is_silent());
    }
}
