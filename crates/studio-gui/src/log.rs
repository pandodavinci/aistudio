//! GUI log file: `<data>/logs/gui.log`. Every user action, request result and server event, so
//! a session can be diagnosed afterwards. Also echoed to stderr when STUDIO_GUI_LOG is set.

use std::io::Write;
use std::sync::Mutex;

static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

pub fn init() {
    let dir = studio_core::paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("gui.log");
    // Keep the file small: start over past 5 MB.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 5 << 20) {
        let _ = std::fs::rename(&path, dir.join("gui.log.old"));
    }
    if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        *FILE.lock().unwrap() = Some(f);
    }
    info(&format!("===== GUI session start (pid {}) =====", std::process::id()));
}

pub fn info(msg: &str) {
    let line = format!("{} {msg}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"));
    if let Some(f) = FILE.lock().unwrap().as_mut() {
        let _ = f.write_all(line.as_bytes());
    }
    if std::env::var_os("STUDIO_GUI_LOG").is_some() {
        eprint!("[gui] {line}");
    }
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::info(&format!($($arg)*)) };
}
