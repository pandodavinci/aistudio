//! Supervision of the Python workers: the Flash music engine and the stems separator.

pub mod arrange;
pub mod audio;
pub mod backend;
pub mod beats;
pub mod drum_hits;
pub mod encode;
pub mod flash;
pub mod gpu;
pub mod listen;
pub mod midi_file;
pub mod process;
pub mod samples;
pub mod stems;
pub mod structure;
pub mod synth;
pub mod transcribe;

pub use backend::{Cancelled, MusicBackend, catalog};
pub use flash::{FlashConfig, FlashEngine, FlashEvent};
pub use tokio_util::sync::CancellationToken;
