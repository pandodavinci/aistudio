//! Data folder layout.
//! Linux: ~/.local/share/spacebench/aistudio
//! Windows: %LOCALAPPDATA%\spacebench\aistudio
//! macOS: ~/Library/Application Support/spacebench/aistudio
//! Override with STUDIO_DATA_DIR.

use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("STUDIO_DATA_DIR") {
        return PathBuf::from(dir);
    }
    directories::BaseDirs::new()
        .map(|d| d.data_local_dir().join("spacebench").join("aistudio"))
        .unwrap_or_else(|| PathBuf::from("spacebench-aistudio-data"))
}

/// One folder per song: `song.json`, `audio.flac`, `stems/*.flac` (WAV in songs from before).
pub fn songs_dir() -> PathBuf {
    data_dir().join("songs")
}

/// The Flash engine's own `--out` directory (it locks `engine.lock` inside).
pub fn engine_dir() -> PathBuf {
    data_dir().join("engine")
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

/// `.sf2` files for the built-in synth.
pub fn soundfonts_dir() -> PathBuf {
    data_dir().join("soundfonts")
}

/// The user's own drum sounds, by name.
pub fn samples_dir() -> PathBuf {
    data_dir().join("samples")
}

/// Weights of the separation model.
pub fn separator_models_dir() -> PathBuf {
    data_dir().join("models").join("separator")
}

/// Weights of a music generation model (e.g. `models/ace-music-flash`).
pub fn music_models_dir(model_id: &str) -> PathBuf {
    data_dir().join("models").join(model_id)
}
