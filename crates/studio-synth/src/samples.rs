//! The user's own drum sounds: short WAVs in the data folder, used by name in a `DrumKit`.

use std::collections::HashMap;
use std::sync::Arc;
use studio_core::{DrumKit, paths};

/// Longest sample, in seconds.
pub const MAX_SECS: f64 = 10.0;

/// Name → stereo at 48 kHz.
pub type Bank = HashMap<String, Arc<Vec<[f32; 2]>>>;

pub fn list() -> Vec<String> {
    let files = std::fs::read_dir(paths::samples_dir()).into_iter().flatten().flatten().map(|e| e.path());
    let mut names: Vec<String> = files.filter(|p| p.extension().is_some_and(|e| e == "wav")).filter_map(|p| Some(p.file_stem()?.to_str()?.to_string())).collect();
    names.sort();
    names
}

fn load(name: &str) -> Option<Arc<Vec<[f32; 2]>>> {
    // Names are slugs; anything else (a path…) is no sample.
    if name.is_empty() || name != studio_core::slug(name) {
        return None;
    }
    let mut r = hound::WavReader::open(paths::samples_dir().join(format!("{name}.wav"))).ok()?;
    let samples: Vec<f32> = r.samples::<i16>().map_while(Result::ok).map(|s| s as f32 / 32768.0).collect();
    Some(Arc::new(samples.chunks_exact(2).map(|f| [f[0], f[1]]).collect()))
}

/// The samples a kit uses. One that is missing is left out: the built-in sound plays instead.
pub fn bank(kit: &DrumKit) -> Bank {
    kit.samples.values().filter_map(|n| Some((n.clone(), load(n)?))).collect()
}
