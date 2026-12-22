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
    pub punch: f32,
    pub snap: f32,
    pub drive: f32,
    pub tone: f32,
    pub reverb: f32,
}

impl Default for DrumKit {
    fn default() -> Self {
        Self { pieces: BTreeMap::new(), punch: 0.5, snap: 0.5, drive: 0.1, tone: 16000.0, reverb: 0.08 }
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
