//! Writes a MIDI track as a Standard MIDI File, for DAWs.

use studio_core::{Beats, MidiTrack};

const TICKS_PER_BEAT: f64 = 480.0;

/// `beat_zero`: where the song's beat 0 goes, in beats from the start of the file.
pub fn write(track: &MidiTrack, grid: &Beats, beat_zero: f64) -> Vec<u8> {
    let channel = if track.drums { 9u8 } else { 0 };
    let mut data = Vec::new();
    let mut meta = |kind: u8, body: &[u8]| {
        data.extend([0, 0xFF, kind]);
        number(&mut data, body.len() as u32);
        data.extend(body);
    };
    meta(0x03, track.name.as_bytes());
    let micros = (60e6 / grid.bpm).round() as u32;
    meta(0x51, &micros.to_be_bytes()[1..]);
    // n/4; 24 clocks per click, 8 thirty-seconds per beat.
    meta(0x58, &[grid.per_bar as u8, 2, 24, 8]);
    if !track.drums {
        data.extend([0, 0xC0, track.program]);
    }
    let tick = |beat: f64| ((beat + beat_zero) * TICKS_PER_BEAT).round().max(0.0) as u32;
    // (tick, on, pitch, velocity): at the same tick, offs first.
    let mut events = Vec::new();
    for n in &track.notes {
        let (from, to) = (tick(n.start), tick(n.start + n.duration));
        if to > from {
            events.push((from, true, n.pitch, n.velocity));
            events.push((to, false, n.pitch, 0));
        }
    }
    events.sort();
    let mut now = 0;
    for (at, on, pitch, velocity) in events {
        number(&mut data, at - now);
        data.extend([if on { 0x90 } else { 0x80 } | channel, pitch, velocity]);
        now = at;
    }
    data.extend([0, 0xFF, 0x2F, 0]);

    let mut out = b"MThd".to_vec();
    out.extend([0, 0, 0, 6, 0, 0, 0, 1]);
    out.extend((TICKS_PER_BEAT as u16).to_be_bytes());
    out.extend(b"MTrk");
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    out
}

/// A variable-length quantity: 7 bits per byte, high bit = more follows.
fn number(out: &mut Vec<u8>, n: u32) {
    for shift in [21, 14, 7] {
        if n >> shift != 0 {
            out.push((n >> shift) as u8 & 0x7F | 0x80);
        }
    }
    out.push(n as u8 & 0x7F);
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::Note;

    #[test]
    fn writes_notes_at_the_right_ticks() {
        let note = |start, pitch| Note { start, duration: 1.0, pitch, velocity: 100 };
        let track = MidiTrack {
            id: "x".into(),
            name: "Lead".into(),
            program: 80,
            drums: false,
            synth: None,
            kit: None,
            notes: vec![note(0.0, 60), note(1.0, 60)],
            path: Default::default(),
            mix: Default::default(),
        };
        let bytes = write(&track, &Beats { bpm: 120.0, first: 0.3, per_bar: 4 }, 4.0);
        assert_eq!(&bytes[..14], b"MThd\0\0\0\x06\0\0\0\x01\x01\xE0");
        assert_eq!(u32::from_be_bytes(bytes[18..22].try_into().unwrap()) as usize, bytes.len() - 22);
        let body = &bytes[22..];
        let has = |part: &[u8]| body.windows(part.len()).any(|w| w == part);
        assert!(has(&[0xFF, 0x51, 3, 0x07, 0xA1, 0x20]), "120 BPM = 500000 us per beat");
        // On after a bar (4 * 480 = 1920 = 0x8F 0x00), off a beat (480 = 0x83 0x60) later, on again at once.
        assert!(has(&[0x8F, 0x00, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0, 0, 0x90, 60, 100]));
        assert!(bytes.ends_with(&[0, 0xFF, 0x2F, 0]));
    }
}
