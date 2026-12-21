//! Supervision of the Python workers: the Flash music engine and the stems separator.

pub mod audio;
pub mod backend;
pub mod encode;
pub mod flash;
pub mod gpu;
pub mod process;
pub mod stems;

pub use backend::{MusicBackend, catalog};
pub use flash::{FlashConfig, FlashEngine, FlashEvent};
