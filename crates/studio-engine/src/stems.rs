//! Runs `worker/stems.py` (one process per import, so its VRAM is freed when it exits).

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use studio_core::Track;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::backend::ProgressFn;
use crate::process;

pub struct Separated {
    pub source: PathBuf,
    pub duration_secs: f64,
    pub tracks: Vec<Track>,
}

/// `worker/` folder: STUDIO_WORKER_DIR, else next to the executable, else the source tree.
pub fn worker_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("STUDIO_WORKER_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("worker")))
        && dir.join("stems.py").is_file()
    {
        return dir;
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../worker")
}

/// `worker/music/` folder for the self-contained music generation runtime.
pub(crate) fn music_worker_dir() -> PathBuf {
    worker_dir().join("music")
}

pub(crate) fn uv() -> PathBuf {
    if let Ok(uv) = std::env::var("STUDIO_UV") {
        return uv.into();
    }
    // The one that comes with a downloaded Studio.
    let name = if cfg!(windows) { "uv.exe" } else { "uv" };
    if let Some(p) = std::env::current_exe().ok().map(|e| e.with_file_name(name)).filter(|p| p.is_file()) {
        return p;
    }
    let home_uv = directories::BaseDirs::new().map(|b| {
        b.home_dir().join(".local/bin").join(if cfg!(windows) { "uv.exe" } else { "uv" })
    });
    match home_uv {
        Some(p) if p.is_file() => p,
        _ => "uv".into(),
    }
}

/// The 48 kHz copy the worker makes of what it is given (or that it is given), in the song's folder.
pub const AUDIO_FILE: &str = "audio.wav";

/// Separate `input` into `<out>/stems/*.wav`. `input` is first converted to `<out>/audio.wav`
/// unless it already is that file.
pub async fn separate(input: &Path, out: &Path, progress: ProgressFn) -> Result<Separated> {
    run_worker(input, out, false, progress).await
}

/// Only convert `input` to `<out>/audio.wav` (48 kHz stereo 16-bit). `tracks` is empty.
pub async fn convert(input: &Path, out: &Path, progress: ProgressFn) -> Result<Separated> {
    run_worker(input, out, true, progress).await
}

/// Removes the worker's `sep_*` scratch folders when dropped. The worker does it itself when it
/// fails; this covers the case where it was killed.
struct ScratchCleanup<'a>(&'a Path);

impl Drop for ScratchCleanup<'_> {
    fn drop(&mut self) {
        for e in std::fs::read_dir(self.0).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with("sep_") {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

/// Dropping the returned future (job cancelled, server stopping) kills the worker and its children.
async fn run_worker(input: &Path, out: &Path, convert_only: bool, mut progress: ProgressFn) -> Result<Separated> {
    std::fs::create_dir_all(out)?;
    let worker = worker_dir();
    let log = std::fs::File::create(out.join("separate.log"))?;
    let mut cmd = Command::new(uv());
    cmd.arg("run")
        .arg("--project")
        .arg(&worker)
        .arg("python")
        .arg(worker.join("stems.py"))
        .arg("--input")
        .arg(input)
        .arg("--out")
        .arg(out)
        .arg("--model-dir")
        .arg(studio_core::paths::separator_models_dir())
        .arg("--source")
        .arg(AUDIO_FILE)
        .args(convert_only.then_some("--convert-only"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .kill_on_drop(true);
    process::isolate(&mut cmd);
    // Dropped in reverse order: kill the tree, then the child handle, then clean its folder.
    let _scratch = ScratchCleanup(out);
    let mut child = cmd.spawn().context("spawn uv for the stems worker")?;
    let mut tree = process::TreeGuard::new(&child);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut stage = String::from("separating");
    // The model reports 0→1 progress twice (two passes); fold them into one 0→1.
    let (mut pass, mut last) = (0u32, 0.0f64);
    let mut result = None;
    let mut error = None;
    while let Some(line) = lines.next_line().await? {
        let Ok(ev) = serde_json::from_str::<Value>(&line) else { continue };
        match ev.get("event").and_then(Value::as_str) {
            Some("stage") => {
                stage = match ev["stage"].as_str().unwrap_or("") {
                    // Not the music model: say so, so clients don't confuse the two.
                    "loading model" => "loading the splitter".to_string(),
                    s => s.to_string(),
                };
                progress(&stage, None);
            }
            Some("progress") if stage == "separating" => {
                let Some(f) = ev["fraction"].as_f64() else { continue };
                if f + 0.5 < last {
                    pass += 1;
                }
                last = f;
                progress(&stage, Some(((pass as f64 + f) / 2.0).min(0.99) as f32));
            }
            Some("done") => result = Some(ev),
            Some("error") => error = ev["message"].as_str().map(str::to_string),
            _ => {}
        }
    }
    let status = child.wait().await?;
    tree.disarm();
    if let Some(e) = error {
        bail!("separation failed: {e}");
    }
    let Some(done) = result else {
        bail!("separation worker exited ({status}) without a result; see {}", out.join("separate.log").display());
    };
    let tracks = done["stems"]
        .as_array()
        .context("no stems")?
        .iter()
        .map(|s| Track {
            name: s["name"].as_str().unwrap_or("").to_string(),
            path: PathBuf::from(s["path"].as_str().unwrap_or("")),
            peak: s["peak"].as_f64().unwrap_or(0.0) as f32,
            mix: Default::default(),
        })
        .collect();
    Ok(Separated {
        source: PathBuf::from(done["source"].as_str().unwrap_or("")),
        duration_secs: done["duration_secs"].as_f64().unwrap_or(0.0),
        tracks,
    })
}
