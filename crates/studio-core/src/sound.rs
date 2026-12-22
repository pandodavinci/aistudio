//! Sounds of the built-in synth and drum machine, as plain numbers: everything is editable, by the
//! user or by an agent, and sounds the same on every machine. `studio-synth` plays them.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wave {
    Sine,
    Triangle,
    #[default]
    Saw,
    Square,
}

impl Wave {
    pub const ALL: [Wave; 4] = [Wave::Sine, Wave::Triangle, Wave::Saw, Wave::Square];

    pub fn name(self) -> &'static str {
        match self {
            Wave::Sine => "sine",
            Wave::Triangle => "triangle",
            Wave::Saw => "saw",
            Wave::Square => "square",
        }
    }
}

/// A synth sound: two oscillators → low-pass filter → volume envelope → effects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Patch {
    pub wave1: Wave,
    pub wave2: Wave,
    pub mix: f32,
    pub interval: f32,
    pub detune: f32,
    pub fm: f32,
    pub sub: f32,
    pub noise: f32,
    pub cutoff: f32,
    pub resonance: f32,
    pub sweep: f32,
    pub sweep_time: f32,
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    pub vibrato: f32,
    pub drive: f32,
    pub chorus: f32,
    pub delay: f32,
    pub reverb: f32,
}

impl Default for Patch {
    fn default() -> Self {
        Self {
            wave1: Wave::Saw,
            wave2: Wave::Saw,
            mix: 0.4,
            interval: 0.0,
            detune: 8.0,
            fm: 0.0,
            sub: 0.0,
            noise: 0.0,
            cutoff: 3000.0,
            resonance: 0.15,
            sweep: 1.0,
            sweep_time: 0.4,
            attack: 0.005,
            decay: 0.4,
            sustain: 0.6,
            release: 0.25,
            vibrato: 0.0,
            drive: 0.0,
            chorus: 0.0,
            delay: 0.0,
            reverb: 0.1,
        }
    }
}

/// One adjustable number of a sound: how to show, limit and reach it.
pub struct Param<T: 'static> {
    pub key: &'static str,
    /// What it does, for the user and for agents.
    pub help: &'static str,
    pub min: f32,
    pub max: f32,
    /// The slider moves by ratio, for times and frequencies.
    pub log: bool,
    pub get: fn(&T) -> f32,
    pub get_mut: fn(&mut T) -> &mut f32,
}

impl<T> Param<T> {
    /// Slider position 0..1 of a value, and back.
    pub fn position(&self, value: f32) -> f32 {
        let v = value.clamp(self.min, self.max);
        if self.log { (v / self.min).ln() / (self.max / self.min).ln() } else { (v - self.min) / (self.max - self.min) }
    }
    pub fn value(&self, position: f32) -> f32 {
        let p = position.clamp(0.0, 1.0);
        if self.log { self.min * (self.max / self.min).powf(p) } else { self.min + p * (self.max - self.min) }
    }
}

macro_rules! params {
    ($t:ty: $($field:ident, $min:expr, $max:expr, $log:expr, $help:expr;)*) => {
        &[$(Param::<$t> { key: stringify!($field), help: $help, min: $min, max: $max, log: $log, get: |p| p.$field, get_mut: |p| &mut p.$field }),*]
    };
}

impl Patch {
    pub const PARAMS: &'static [Param<Patch>] = params![Patch:
        mix, 0.0, 1.0, false, "balance of oscillator 1 (0) and 2 (1)";
        interval, -24.0, 24.0, false, "oscillator 2 above or below, in semitones";
        detune, 0.0, 50.0, false, "width: oscillator 2 out of tune left and right, in cents";
        fm, 0.0, 1.0, false, "oscillator 2 bends 1: bells, metal, e-piano";
        sub, 0.0, 1.0, false, "sine an octave below";
        noise, 0.0, 1.0, false, "breath";
        cutoff, 60.0, 16000.0, true, "filter: brightness, in Hz";
        resonance, 0.0, 0.95, false, "filter: whistle at the cutoff";
        sweep, 0.0, 6.0, false, "filter opens by this many octaves at each note";
        sweep_time, 0.01, 4.0, true, "seconds for the filter to close again";
        attack, 0.001, 4.0, true, "seconds to full volume";
        decay, 0.01, 6.0, true, "seconds down to the sustain level";
        sustain, 0.0, 1.0, false, "volume while the note is held";
        release, 0.01, 6.0, true, "seconds to silence after the note";
        vibrato, 0.0, 60.0, false, "pitch wobble, in cents";
        drive, 0.0, 1.0, false, "distortion";
        chorus, 0.0, 1.0, false, "thick, moving stereo";
        delay, 0.0, 1.0, false, "echoes in time with the song";
        reverb, 0.0, 1.0, false, "room";
    ];

    pub fn clamped(mut self) -> Self {
        for p in Self::PARAMS {
            let v = (p.get)(&self);
            *(p.get_mut)(&mut self) = if v.is_finite() { v.clamp(p.min, p.max) } else { p.min };
        }
        self
    }

    /// Starting points, by name.
    pub fn presets() -> Vec<(&'static str, Patch)> {
        use Wave::*;
        let d = Patch::default;
        vec![
            ("keys", Patch { wave1: Sine, wave2: Sine, mix: 0.0, interval: 12.0, detune: 3.0, fm: 0.22, cutoff: 6000.0, decay: 1.4, sustain: 0.15, release: 0.3, chorus: 0.3, reverb: 0.2, ..d() }),
            ("pluck", Patch { wave2: Square, mix: 0.3, cutoff: 500.0, resonance: 0.3, sweep: 3.5, sweep_time: 0.15, decay: 0.5, sustain: 0.0, release: 0.3, delay: 0.25, reverb: 0.2, ..d() }),
            ("lead", Patch { wave1: Square, mix: 0.45, detune: 12.0, cutoff: 3500.0, sweep: 1.5, attack: 0.01, sustain: 0.8, vibrato: 12.0, drive: 0.2, delay: 0.25, reverb: 0.15, ..d() }),
            ("soft lead", Patch { wave1: Triangle, wave2: Sine, mix: 0.3, interval: 12.0, cutoff: 4000.0, sweep: 0.0, attack: 0.03, sustain: 0.85, vibrato: 14.0, delay: 0.2, reverb: 0.25, ..d() }),
            ("warm pad", Patch { mix: 0.5, detune: 16.0, sub: 0.2, cutoff: 900.0, sweep: 1.0, sweep_time: 3.0, attack: 0.7, decay: 2.0, sustain: 0.8, release: 1.5, chorus: 0.5, reverb: 0.5, ..d() }),
            ("strings", Patch { mix: 0.5, detune: 14.0, cutoff: 3200.0, sweep: 0.0, attack: 0.15, sustain: 0.9, release: 0.5, vibrato: 6.0, chorus: 0.6, reverb: 0.35, ..d() }),
            ("organ", Patch { wave1: Sine, wave2: Sine, mix: 0.45, interval: 19.0, detune: 1.0, sub: 0.6, cutoff: 9000.0, sweep: 0.0, sustain: 1.0, release: 0.05, vibrato: 5.0, chorus: 0.4, ..d() }),
            ("bell", Patch { wave1: Sine, wave2: Sine, mix: 0.0, interval: 19.0, detune: 2.0, fm: 0.55, cutoff: 12000.0, sweep: 0.0, decay: 3.0, sustain: 0.0, release: 2.0, reverb: 0.4, ..d() }),
            ("sub bass", Patch { wave1: Triangle, wave2: Sine, mix: 0.3, detune: 0.0, sub: 0.7, cutoff: 700.0, sweep: 0.5, sustain: 0.9, release: 0.08, reverb: 0.0, ..d() }),
            ("synth bass", Patch { wave2: Square, mix: 0.4, interval: -12.0, detune: 5.0, sub: 0.3, cutoff: 350.0, resonance: 0.3, sweep: 2.8, sweep_time: 0.2, decay: 0.3, sustain: 0.5, release: 0.08, drive: 0.25, reverb: 0.0, ..d() }),
            ("acid bass", Patch { mix: 0.0, detune: 0.0, cutoff: 250.0, resonance: 0.8, sweep: 4.0, sweep_time: 0.18, decay: 0.3, sustain: 0.3, release: 0.05, drive: 0.5, reverb: 0.0, ..d() }),
            ("chip", Patch { wave1: Square, wave2: Square, mix: 0.0, detune: 0.0, cutoff: 16000.0, resonance: 0.0, sweep: 0.0, decay: 0.2, sustain: 0.5, release: 0.03, reverb: 0.0, ..d() }),
        ]
    }

    pub fn preset(name: &str) -> Option<Patch> {
        Self::presets().into_iter().find(|(n, _)| *n == name).map(|(_, p)| p)
    }

    /// The nearest thing to a General MIDI program, for machines without a SoundFont.
    pub fn for_program(program: u8) -> Patch {
        let name = match program {
            0..=7 => "keys",
            8..=15 => "bell",
            16..=23 => "organ",
            24..=31 => "pluck",
            32..=37 => "sub bass",
            38..=39 => "synth bass",
            40..=55 => "strings",
            56..=79 => "soft lead",
            80..=87 => "lead",
            88..=103 => "warm pad",
            _ => "pluck",
        };
        Self::preset(name).unwrap()
    }
}

/// Effects on a track, stems and synths alike. The default is off: the track as it is.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fx {
    pub low_cut: f32,
    pub low: f32,
    pub mid: f32,
    pub mid_hz: f32,
    pub high: f32,
    pub high_cut: f32,
    pub threshold: f32,
    pub ratio: f32,
    pub attack: f32,
    pub release: f32,
    pub warmth: f32,
    pub width: f32,
    pub echo: f32,
    pub echo_beats: f32,
    pub echo_repeat: f32,
    pub reverb: f32,
    pub reverb_size: f32,
    pub level: f32,
}

impl Default for Fx {
    fn default() -> Self {
        Self {
            low_cut: 20.0,
            low: 0.0,
            mid: 0.0,
            mid_hz: 1000.0,
            high: 0.0,
            high_cut: 20_000.0,
            threshold: 0.0,
            ratio: 3.0,
            attack: 10.0,
            release: 120.0,
            warmth: 0.0,
            width: 1.0,
            echo: 0.0,
            echo_beats: 0.75,
            echo_repeat: 0.4,
            reverb: 0.0,
            reverb_size: 0.5,
            level: 0.0,
        }
    }
}

impl Fx {
    pub const PARAMS: &'static [Param<Fx>] = params![Fx:
        low_cut, 20.0, 1000.0, true, "EQ: removes everything below, in Hz (20 = off): rumble, mud";
        low, -15.0, 15.0, false, "EQ: the lows, under 180 Hz or so, in dB: body, weight";
        mid, -15.0, 15.0, false, "EQ: the middle, around mid_hz, in dB";
        mid_hz, 150.0, 8000.0, true, "EQ: where the middle is: 300 boxy, 1000 nasal, 3000 presence";
        high, -15.0, 15.0, false, "EQ: the highs, over 5000 Hz or so, in dB: air, clarity, hiss";
        high_cut, 100.0, 20000.0, true, "EQ: removes everything above, in Hz (20000 = off): the filter to open and close over time";
        threshold, -50.0, 0.0, false, "compressor: works on what is louder than this, in dB (0 = off)";
        ratio, 1.0, 20.0, true, "compressor: how hard it holds down (2 gentle, 4 firm, 10+ flat)";
        attack, 0.1, 100.0, true, "compressor: ms before it acts; slow (30) lets hits through: punch";
        release, 10.0, 1000.0, true, "compressor: ms to let go";
        warmth, 0.0, 1.0, false, "tape-like saturation: rounder and fuller, dirty when high";
        width, 0.0, 2.0, false, "stereo: 0 mono, 1 as it is, 2 wide";
        echo, 0.0, 1.0, false, "echo: how loud";
        echo_beats, 0.25, 2.0, false, "echo: time between repeats, in beats";
        echo_repeat, 0.0, 0.9, false, "echo: how long it goes on";
        reverb, 0.0, 1.0, false, "reverb: how much room";
        reverb_size, 0.0, 1.0, false, "reverb: from small room to cathedral";
        level, -12.0, 12.0, false, "louder or quieter at the end, in dB; peaks are rounded off, never cut";
    ];

    /// Anything to hear? (A frequency or a time alone does nothing.)
    pub fn is_heard(&self) -> bool {
        self.low_cut > 21.0
            || self.high_cut < 19_500.0
            || self.level.abs() > 0.05
            || [self.low, self.mid, self.high].iter().any(|g| g.abs() > 0.05)
            || (self.threshold < -0.1 && self.ratio > 1.01)
            || self.warmth > 0.001
            || (self.width - 1.0).abs() > 0.005
            || self.echo > 0.001
            || self.reverb > 0.001
    }

    pub fn clamped(mut self) -> Self {
        for p in Self::PARAMS {
            let v = (p.get)(&self);
            *(p.get_mut)(&mut self) = if v.is_finite() { v.clamp(p.min, p.max) } else { (p.get)(&Self::default()) };
        }
        self
    }

    pub fn presets() -> Vec<(&'static str, Fx)> {
        let d = Fx::default;
        vec![
            ("warm voice", Fx { low_cut: 70.0, low: 4.5, mid: -3.0, mid_hz: 3200.0, high: -6.0, threshold: -22.0, ratio: 2.5, warmth: 0.4, reverb: 0.12, reverb_size: 0.4, ..d() }),
            ("clear voice", Fx { low_cut: 110.0, low: -1.0, mid: 3.0, mid_hz: 3500.0, high: 3.5, threshold: -24.0, ratio: 3.0, attack: 6.0, reverb: 0.08, ..d() }),
            ("dreamy voice", Fx { low_cut: 130.0, high: 2.0, threshold: -24.0, ratio: 3.0, width: 1.2, echo: 0.3, reverb: 0.5, reverb_size: 0.85, ..d() }),
            ("punchy drums", Fx { low: 2.0, mid: -3.0, mid_hz: 400.0, high: 1.5, threshold: -22.0, ratio: 4.0, attack: 35.0, release: 60.0, ..d() }),
            ("crushed drums", Fx { low: 1.0, threshold: -36.0, ratio: 12.0, attack: 2.0, release: 60.0, warmth: 0.6, high: -1.0, ..d() }),
            ("tight bass", Fx { low_cut: 35.0, low: 1.5, mid: -3.0, mid_hz: 250.0, threshold: -24.0, ratio: 5.0, attack: 15.0, release: 100.0, warmth: 0.2, width: 0.0, ..d() }),
            ("old radio", Fx { low_cut: 450.0, low: -12.0, mid: 7.0, mid_hz: 1600.0, high: -14.0, threshold: -28.0, ratio: 6.0, warmth: 0.5, width: 0.0, ..d() }),
            ("lo-fi", Fx { low_cut: 60.0, low: 2.0, high: -9.0, threshold: -20.0, ratio: 3.0, warmth: 0.45, width: 0.8, ..d() }),
            ("dub echo", Fx { low_cut: 90.0, echo: 0.55, echo_beats: 0.75, echo_repeat: 0.65, reverb: 0.2, reverb_size: 0.6, ..d() }),
            ("far away", Fx { low_cut: 200.0, low: -4.0, high: -6.0, reverb: 0.8, reverb_size: 0.9, ..d() }),
        ]
    }

    /// For the whole mix.
    pub fn master_presets() -> Vec<(&'static str, Fx)> {
        let d = Fx::default;
        vec![
            ("finished", Fx { low_cut: 28.0, low: 1.0, mid: -1.0, mid_hz: 350.0, high: 1.5, threshold: -16.0, ratio: 2.0, attack: 30.0, release: 150.0, warmth: 0.12, width: 1.08, level: 2.5, ..d() }),
            ("loud", Fx { low_cut: 32.0, low: 1.0, high: 2.0, threshold: -20.0, ratio: 3.0, attack: 15.0, release: 100.0, warmth: 0.2, level: 5.0, ..d() }),
            ("soft and warm", Fx { low_cut: 25.0, low: 2.0, high: -3.0, threshold: -18.0, ratio: 2.0, attack: 30.0, release: 200.0, warmth: 0.3, level: 1.0, ..d() }),
            ("wide and airy", Fx { low_cut: 30.0, mid: -1.5, mid_hz: 400.0, high: 3.0, threshold: -16.0, ratio: 1.8, attack: 30.0, release: 180.0, width: 1.3, reverb: 0.06, level: 2.0, ..d() }),
            ("old cassette", Fx { low_cut: 70.0, low: 2.0, high: -5.0, high_cut: 9000.0, threshold: -20.0, ratio: 3.0, warmth: 0.5, width: 0.7, level: 1.0, ..d() }),
        ]
    }

    pub fn preset(name: &str) -> Option<Fx> {
        Self::presets().into_iter().chain(Self::master_presets()).find(|(n, _)| *n == name).map(|(_, p)| p)
    }
}

/// The pieces of the drum machine: General MIDI pitch and name, in the order of the step grid.
pub const DRUM_PIECES: [(u8, &str); 12] = [
    (36, "kick"),
    (38, "snare"),
    (39, "clap"),
    (37, "rim"),
    (42, "closed hat"),
    (46, "open hat"),
    (45, "low tom"),
    (47, "mid tom"),
    (50, "high tom"),
    (49, "crash"),
    (51, "ride"),
    (56, "cowbell"),
];

/// The piece that plays a General MIDI drum pitch (alternate kicks, snares, toms… share one).
pub fn drum_piece(pitch: u8) -> u8 {
    match pitch {
        0..=36 => 36,
        38 | 40 => 38,
        41 | 43 | 45 => 45,
        42 | 44 => 42,
        47 | 48 => 47,
        52 | 55 | 57 => 49,
        53 | 59 => 51,
        37 | 39 | 46 | 49 | 50 | 51 | 56 => pitch,
        _ => 37,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DrumPiece {
    pub level: f32,
    pub tune: f32,
    pub decay: f32,
}

impl Default for DrumPiece {
    fn default() -> Self {
        Self { level: 1.0, tune: 0.0, decay: 1.0 }
    }
}

impl DrumPiece {
    pub const PARAMS: &'static [Param<DrumPiece>] = params![DrumPiece:
        level, 0.0, 1.5, false, "volume";
        tune, -12.0, 12.0, false, "higher or lower, in semitones";
        decay, 0.2, 4.0, true, "shorter or longer (1 = normal)";
    ];
}

/// A drum machine sound: synthesised pieces, each adjustable, and what they all go through.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DrumKit {
    /// By name (see `DRUM_PIECES`). Pieces left out are as they come.
    pub pieces: BTreeMap<String, DrumPiece>,
    /// Pieces that play one of the user's samples instead of the built-in sound: piece → sample.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub samples: BTreeMap<String, String>,
    pub punch: f32,
    pub snap: f32,
    pub drive: f32,
    pub tone: f32,
    pub reverb: f32,
}

impl Default for DrumKit {
    fn default() -> Self {
        Self { pieces: BTreeMap::new(), samples: BTreeMap::new(), punch: 0.5, snap: 0.5, drive: 0.1, tone: 16000.0, reverb: 0.08 }
    }
}

impl DrumKit {
    pub const PARAMS: &'static [Param<DrumKit>] = params![DrumKit:
        punch, 0.0, 1.0, false, "attack of the kick and toms";
        snap, 0.0, 1.0, false, "noise in the snare";
        drive, 0.0, 1.0, false, "distortion";
        tone, 1000.0, 16000.0, true, "brightness of the whole kit, in Hz";
        reverb, 0.0, 1.0, false, "room";
    ];

    pub fn piece(&self, name: &str) -> DrumPiece {
        self.pieces.get(name).copied().unwrap_or_default()
    }

    /// Err: a piece that does not exist.
    pub fn checked(mut self) -> Result<Self, String> {
        for p in Self::PARAMS {
            let v = (p.get)(&self);
            *(p.get_mut)(&mut self) = if v.is_finite() { v.clamp(p.min, p.max) } else { p.min };
        }
        // An empty name: back to the built-in sound.
        self.samples.retain(|_, sample| !sample.is_empty());
        if let Some(name) = self.samples.keys().find(|k| !DRUM_PIECES.iter().any(|(_, n)| n == k)) {
            return Err(format!("no drum piece {name:?}"));
        }
        for (name, piece) in &mut self.pieces {
            if !DRUM_PIECES.iter().any(|(_, n)| n == name) {
                return Err(format!("no drum piece {name:?}: there are {}", DRUM_PIECES.map(|(_, n)| n).join(", ")));
            }
            for p in DrumPiece::PARAMS {
                let v = (p.get)(piece);
                *(p.get_mut)(piece) = if v.is_finite() { v.clamp(p.min, p.max) } else { p.min };
            }
        }
        Ok(self)
    }

    pub fn presets() -> Vec<(&'static str, DrumKit)> {
        let kit = |pieces: &[(&str, f32, f32, f32)], punch, snap, drive, tone, reverb| DrumKit {
            pieces: pieces.iter().map(|(n, level, tune, decay)| (n.to_string(), DrumPiece { level: *level, tune: *tune, decay: *decay })).collect(),
            samples: BTreeMap::new(),
            punch,
            snap,
            drive,
            tone,
            reverb,
        };
        vec![
            ("studio", DrumKit::default()),
            ("808", kit(&[("kick", 1.2, -3.0, 2.8), ("snare", 0.9, 0.0, 0.8), ("closed hat", 0.8, 0.0, 0.7), ("cowbell", 1.0, 0.0, 1.0)], 0.25, 0.4, 0.15, 14000.0, 0.04)),
            ("house", kit(&[("kick", 1.2, 1.0, 1.1), ("clap", 1.1, 0.0, 1.2), ("open hat", 1.0, 1.0, 0.9)], 0.8, 0.6, 0.25, 16000.0, 0.1)),
            ("lo-fi", kit(&[("kick", 1.1, -1.0, 0.9), ("snare", 1.0, -3.0, 0.9), ("closed hat", 0.7, -4.0, 0.8)], 0.4, 0.45, 0.45, 4200.0, 0.12)),
            ("techno", kit(&[("kick", 1.3, 0.0, 1.5), ("snare", 0.8, 3.0, 0.7), ("closed hat", 0.9, 2.0, 0.6)], 0.95, 0.7, 0.6, 15000.0, 0.15)),
            ("chip", kit(&[("kick", 1.0, 5.0, 0.6), ("snare", 1.0, 5.0, 0.5), ("closed hat", 0.9, 6.0, 0.4)], 1.0, 0.9, 0.7, 9000.0, 0.0)),
        ]
    }

    pub fn preset(name: &str) -> Option<DrumKit> {
        Self::presets().into_iter().find(|(n, _)| *n == name).map(|(_, k)| k)
    }
}
