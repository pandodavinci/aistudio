//! Runs `worker/midi.py`: a stem -> its notes.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::backend::ProgressFn;
use crate::process;

/// A note as heard, in seconds.
pub struct HeardNote {
    pub start: f64,
    pub end: f64,
    pub pitch: u8,
    pub velocity: u8,
}

/// Dropping the returned future kills the worker.
pub async fn transcribe(wav: &Path, stem: &str, mut progress: ProgressFn) -> Result<Vec<HeardNote>> {
    let worker = crate::stems::worker_dir();
    let logs = studio_core::paths::logs_dir();
    std::fs::create_dir_all(&logs)?;
    let log_path = logs.join("midi.log");
    let log = std::fs::File::create(&log_path)?;
    let mut cmd = Command::new(crate::stems::uv());
    cmd.arg("run").arg("--project").arg(&worker).arg("python").arg(worker.join("midi.py"));
    cmd.arg("--input").arg(wav).args(["--track", stem]);
    cmd.arg("--model-dir").arg(studio_core::paths::music_models_dir("basic-pitch"));
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::from(log)).kill_on_drop(true);
    process::isolate(&mut cmd);
    let mut child = cmd.spawn().context("spawn uv for the transcription worker")?;
    let mut tree = process::TreeGuard::new(&child);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let (mut notes, mut error) = (None, None);
    let mut stage = "starting the transcriber".to_string();
    progress(&stage, None);
    while let Some(line) = lines.next_line().await? {
        let Ok(mut ev) = serde_json::from_str::<Value>(&line) else { continue };
        match ev["event"].as_str() {
            Some("stage") => {
                stage = ev["stage"].as_str().unwrap_or_default().to_string();
                progress(&stage, None);
            }
            Some("progress") => progress(&stage, ev["fraction"].as_f64().map(|f| f as f32)),
            Some("done") => notes = Some(serde_json::from_value::<Vec<(f64, f64, u8, u8)>>(ev["notes"].take()).context("notes")?),
            Some("error") => error = ev["message"].as_str().map(str::to_string),
            _ => {}
        }
    }
    let status = child.wait().await?;
    tree.disarm();
    if let Some(e) = error {
        bail!("transcription failed: {e}");
    }
    let Some(notes) = notes else { bail!("the transcription worker exited ({status}); see {}", log_path.display()) };
    Ok(notes.into_iter().map(|(start, end, pitch, velocity)| HeardNote { start, end, pitch, velocity }).collect())
}
