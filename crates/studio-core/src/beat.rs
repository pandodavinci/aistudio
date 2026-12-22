//! Drum parts as text, one character per sixteenth: `X` hard, `x` normal, `o` soft, `.` nothing.
//! `kick: "x...x...x...x..."` is easier to read and write, for agents too, than a list of notes.

use crate::Note;
use crate::sound::{DRUM_PIECES, drum_piece};
use std::collections::BTreeMap;

/// Sixteenths per beat.
const STEPS: f64 = 4.0;

/// The notes between two beats, by piece. Hits off the grid are shown at the nearest step.
pub fn to_text(notes: &[Note], from: f64, to: f64) -> BTreeMap<&'static str, String> {
    let (first, last) = ((from * STEPS).round() as i64, (to * STEPS).round() as i64);
    let mut rows: BTreeMap<&'static str, Vec<u8>> = BTreeMap::new();
    for n in notes {
        let step = (n.start * STEPS).round() as i64;
        let Some((_, name)) = DRUM_PIECES.iter().find(|(p, _)| *p == drum_piece(n.pitch)) else { continue };
        if (first..last).contains(&step) {
            let row = rows.entry(name).or_insert_with(|| vec![b'.'; (last - first) as usize]);
            row[(step - first) as usize] = if n.velocity >= 112 { b'X' } else if n.velocity >= 78 { b'x' } else { b'o' };
        }
    }
    rows.into_iter().map(|(k, v)| (k, String::from_utf8(v).unwrap())).collect()
}

/// Replace the pieces in `pattern` between two beats; the others stay. A short row repeats.
pub fn write(notes: &mut Vec<Note>, pattern: &BTreeMap<String, String>, from: f64, to: f64) -> Result<(), String> {
    let (first, last) = ((from * STEPS).round() as i64, (to * STEPS).round() as i64);
    for (name, row) in pattern {
        let Some((pitch, _)) = DRUM_PIECES.iter().find(|(_, n)| n == name) else {
            return Err(format!("no drum piece {name:?}: there are {}", DRUM_PIECES.map(|(_, n)| n).join(", ")));
        };
        // Spaces and bars may be there for the eye.
        let steps: Vec<char> = row.chars().filter(|c| !c.is_whitespace() && *c != '|').collect();
        if let Some(bad) = steps.iter().find(|c| !"Xxo.-".contains(**c)) {
            return Err(format!("{name}: {bad:?} is not a step: use X (hard), x, o (soft) and . (nothing)"));
        }
        if steps.is_empty() {
            return Err(format!("{name}: no steps"));
        }
        notes.retain(|n| drum_piece(n.pitch) != *pitch || !(first..last).contains(&((n.start * STEPS).round() as i64)));
        for step in first..last {
            let velocity = match steps[(step - first) as usize % steps.len()] {
                'X' => 122,
                'x' => 95,
                'o' => 58,
                _ => continue,
            };
            notes.push(Note { start: step as f64 / STEPS, duration: 1.0 / STEPS, pitch: *pitch, velocity });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_are_written_and_read() {
        let mut notes = vec![Note { start: 0.0, duration: 0.2, pitch: 42, velocity: 90 }, Note { start: 9.0, duration: 0.2, pitch: 36, velocity: 90 }];
        let p = |rows: &[(&str, &str)]| rows.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<BTreeMap<_, _>>();
        write(&mut notes, &p(&[("kick", "X...|x..."), ("snare", "....x..o")]), 0.0, 4.0).unwrap();
        let text = to_text(&notes, 0.0, 4.0);
        assert_eq!(text["kick"], "X...x...X...x...");
        assert_eq!(text["snare"], "....x..o....x..o");
        assert_eq!(text["closed hat"], "x...............", "other pieces stay");
        assert!(notes.iter().any(|n| n.start == 9.0), "and so do other bars");
        write(&mut notes, &p(&[("kick", ".")]), 0.0, 4.0).unwrap();
        assert!(!to_text(&notes, 0.0, 4.0).contains_key("kick"));
        assert!(write(&mut notes, &p(&[("gong", "x")]), 0.0, 4.0).is_err() && write(&mut notes, &p(&[("kick", "xq")]), 0.0, 4.0).is_err());
    }
}
