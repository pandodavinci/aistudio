//! Data folder layout. Linux: ~/.local/share/studio, Windows: %LOCALAPPDATA%\studio.
//! Override with STUDIO_DATA_DIR.

use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("STUDIO_DATA_DIR") {
        return PathBuf::from(dir);
    }
    directories::ProjectDirs::from("", "", "studio")
        .map(|d| d.data_local_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("studio-data"))
}

/// One folder per song: `song.json`, `audio.wav`, `stems/*.wav`.
pub fn songs_dir() -> PathBuf {
    data_dir().join("songs")
}

/// Folders of the old layout (generations/, projects/) are moved here after migration.
pub fn legacy_dir() -> PathBuf {
    data_dir().join("legacy")
}

/// The Flash engine's own `--out` directory (it locks `engine.lock` inside).
pub fn engine_dir() -> PathBuf {
    data_dir().join("engine")
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

/// Weights of the separation model.
pub fn separator_models_dir() -> PathBuf {
    data_dir().join("models").join("separator")
}
