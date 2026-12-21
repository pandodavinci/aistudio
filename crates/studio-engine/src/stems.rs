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

fn uv() -> PathBuf {
    if let Ok(uv) = std::env::var("STUDIO_UV") {
        return uv.into();
    }
    let home_uv = directories::BaseDirs::new().map(|b| {
        b.home_dir().join(".local/bin").join(if cfg!(windows) { "uv.exe" } else { "uv" })
    });
    match home_uv {
        Some(p) if p.is_file() => p,
        _ => "uv".into(),
    }
}

/// Convert `input` to `<out>/source.wav` and separate it into `<out>/stems/*.wav`.
pub async fn separate(input: &Path, out: &Path, mut progress: ProgressFn) -> Result<Separated> {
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
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .kill_on_drop(true);
    process::isolate(&mut cmd);
    let mut child = cmd.spawn().context("spawn uv for the stems worker")?;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut stage = String::from("separating");
    let mut result = None;
    let mut error = None;
    while let Some(line) = lines.next_line().await? {
        let Ok(ev) = serde_json::from_str::<Value>(&line) else { continue };
        match ev.get("event").and_then(Value::as_str) {
            Some("stage") => {
                stage = ev["stage"].as_str().unwrap_or("").to_string();
                progress(&stage, None);
            }
            Some("progress") if stage == "separating" => {
                progress(&stage, ev["fraction"].as_f64().map(|f| f as f32));
            }
            Some("done") => result = Some(ev),
            Some("error") => error = ev["message"].as_str().map(str::to_string),
            _ => {}
        }
    }
    let status = child.wait().await?;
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
        })
        .collect();
    Ok(Separated {
        source: PathBuf::from(done["source"].as_str().unwrap_or("")),
        duration_secs: done["duration_secs"].as_f64().unwrap_or(0.0),
        tracks,
    })
}
