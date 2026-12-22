//! Supervises `python -m acemusic.engine` (JSON Lines protocol v1 over stdio).
//!
//! Protocol (see docs/protocol.md):
//! - request:  {"version":1,"op":"hello","request":7,"data":{...}}
//! - response: {"version":1,"request":7,"result":{...}} | {"version":1,"request":7,"error":"...","error_type":"..."}
//! - fact:     {"version":1,"kind":"started"|"progress"|"finished"|...,"job":"<id>",...}

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, broadcast, oneshot};

use crate::process;

const PROTOCOL: u64 = 1;
/// What the engine writes in a session folder at the end of its first attempt (always 1 here).
pub const CHECKPOINT: &str = "compute-1.npz";

#[derive(Debug, Clone)]
pub struct FlashConfig {
    /// Python of the venv that has the `acemusic` package.
    pub python: PathBuf,
    /// Directory holding lm-int8/ (or lm-int4/...), dit/, decoder/.
    pub models: PathBuf,
    /// The engine's own output dir (it writes versions/<id>/audio.f32 there).
    pub out: PathBuf,
    /// LM weight bits (4, 8 or 16).
    pub bits: u8,
    /// Where the engine's stderr goes.
    pub log_file: PathBuf,
    /// Model-family launch flags, e.g. `--step-dit turbo`.
    pub extra_args: Vec<String>,
    /// True when the user explicitly overrode STUDIO_FLASH_PYTHON / ACEMUSIC_PYTHON.
    pub custom_python: bool,
    /// True when the user explicitly overrode STUDIO_FLASH_MODELS.
    pub custom_models: bool,
}

impl FlashConfig {
    /// Locate Studio's self-contained music worker (`worker/music/.venv`) and weights folder
    /// (`<data>/models/ace-music-flash`). Neither needs to exist yet: `ensure_ready` sets up the
    /// venv via `uv` and downloads the Hugging Face weights automatically on first use.
    /// Overrides: STUDIO_FLASH_PYTHON (or ACEMUSIC_PYTHON), STUDIO_FLASH_MODELS, STUDIO_FLASH_BITS.
    pub fn discover() -> Result<Self> {
        let music_dir = crate::stems::music_worker_dir();
        let (python, custom_python) = match std::env::var("STUDIO_FLASH_PYTHON").or_else(|_| std::env::var("ACEMUSIC_PYTHON")) {
            Ok(p) => (PathBuf::from(p), true),
            Err(_) => {
                if !music_dir.join("pyproject.toml").is_file() {
                    bail!("music worker not found at {}", music_dir.display());
                }
                let rel = if cfg!(windows) { ".venv/Scripts/python.exe" } else { ".venv/bin/python" };
                (music_dir.join(rel), false)
            }
        };
        let (models, custom_models) = match std::env::var("STUDIO_FLASH_MODELS") {
            Ok(m) => (PathBuf::from(m), true),
            Err(_) => (studio_core::paths::music_models_dir("ace-music-flash"), false),
        };
        let bits = match std::env::var("STUDIO_FLASH_BITS").ok().and_then(|b| b.parse().ok()) {
            Some(b) => b,
            None => lm_bits(&models),
        };
        Ok(Self {
            python,
            models,
            out: studio_core::paths::engine_dir(),
            bits,
            log_file: studio_core::paths::logs_dir().join("flash-engine.log"),
            extra_args: Vec::new(),
            custom_python,
            custom_models,
        })
    }

    pub fn runtime_ready(&self) -> bool {
        self.python.is_file() && (self.custom_python || runtime_marker().is_file())
    }

    /// The weights are there, the language model of the wanted precision included. In a folder of the
    /// user's own the engine finds out itself what it can use.
    pub fn weights_ready(&self) -> bool {
        let has = |folder: &str| self.models.join(folder).join("config.json").is_file();
        if self.custom_models {
            return has("dit");
        }
        // `download.py` adds a line for each language model once all of it is there.
        let complete = std::fs::read_to_string(self.models.join(".studio-complete")).unwrap_or_default();
        let lm = lm_folder(self.bits);
        has("dit") && has(lm) && complete.lines().any(|l| l.trim() == lm)
    }

    /// Ensure the managed Python venv and Hugging Face weights are installed.
    pub async fn ensure_ready(&mut self, progress: &mut crate::backend::ProgressFn) -> Result<()> {
        let logs = studio_core::paths::logs_dir();
        std::fs::create_dir_all(&logs)?;

        if !self.runtime_ready() {
            if self.custom_python {
                bail!("configured Python runtime not found: {}", self.python.display());
            }
            let music_dir = crate::stems::music_worker_dir();
            progress("setting up music runtime", None);
            tracing::info!("setting up music worker environment in {}", music_dir.display());
            let log_path = logs.join("music-setup.log");
            let log = std::fs::OpenOptions::new().create(true).append(true).open(&log_path)?;
            let log_err = log.try_clone()?;
            let mut cmd = Command::new(crate::stems::uv());
            cmd.args(["sync", "--managed-python", "--project"])
                .arg(&music_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::from(log))
                .stderr(Stdio::from(log_err))
                .kill_on_drop(true);
            process::isolate(&mut cmd);
            let mut child = cmd.spawn().context("run uv sync for music worker")?;
            let mut tree = process::TreeGuard::new(&child);
            let status = child.wait().await?;
            tree.disarm();
            if !status.success() {
                bail!("music runtime setup failed ({status}); see {}", log_path.display());
            }
            if !self.python.is_file() {
                bail!("uv sync finished but {} is still missing", self.python.display());
            }
            std::fs::write(runtime_marker(), "")?;
            tracing::info!("music worker environment ready: {}", self.python.display());
        }

        if !self.weights_ready() {
            if self.custom_models {
                bail!("Flash weights not found in {}", self.models.display());
            }
            let music_dir = crate::stems::music_worker_dir();
            let script = music_dir.join("download.py");
            progress("downloading model", Some(0.0));
            tracing::info!("downloading ACE Music V1 Flash weights ({}-bit) into {}", self.bits, self.models.display());
            let log_path = logs.join("music-download.log");
            let log = std::fs::OpenOptions::new().create(true).append(true).open(&log_path)?;
            let mut cmd = Command::new(&self.python);
            cmd.arg(&script)
                .arg("--out")
                .arg(&self.models)
                .args(["--bits", &self.bits.to_string()])
                .args(cfg!(target_os = "macos").then_some("--mlx"))
                .env("PYTHONUNBUFFERED", "1")
                .env("PYTHONIOENCODING", "utf-8")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::from(log))
                .kill_on_drop(true);
            process::isolate(&mut cmd);
            let mut child = cmd.spawn().context("spawn model downloader")?;
            let mut tree = process::TreeGuard::new(&child);
            let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
            let mut error = None;
            let mut done = false;
            while let Some(line) = lines.next_line().await? {
                let Ok(ev) = serde_json::from_str::<Value>(&line) else { continue };
                match ev.get("event").and_then(Value::as_str) {
                    Some("progress") => {
                        if let Some(f) = ev.get("fraction").and_then(Value::as_f64) {
                            progress("downloading model", Some(f as f32));
                        }
                    }
                    Some("done") => done = true,
                    Some("error") => error = ev.get("message").and_then(Value::as_str).map(str::to_string),
                    _ => {}
                }
            }
            let status = child.wait().await?;
            tree.disarm();
            if let Some(e) = error {
                bail!("model download failed: {e}");
            }
            if !status.success() || !done {
                bail!("model download failed ({status}); see {}", log_path.display());
            }
            if std::env::var("STUDIO_FLASH_BITS").is_err() {
                self.bits = lm_bits(&self.models);
            }
            tracing::info!("ACE Music V1 Flash weights downloaded to {}", self.models.display());
        }
        Ok(())
    }
}

/// Written once `uv sync` has finished: an interrupted setup leaves a venv that has a Python but
/// not all the packages. (On a complete venv without the marker, `uv sync` is a quick no-op.)
fn runtime_marker() -> PathBuf {
    crate::stems::music_worker_dir().join(".venv").join(".studio-complete")
}

/// The language model of a precision. As `lm_folder` in `download.py`.
fn lm_folder(bits: u8) -> &'static str {
    match (cfg!(target_os = "macos"), bits) {
        (true, 8) => "lm-mlx-8bit",
        (true, _) => "lm-mlx-4bit",
        (_, 4) => "lm-int4",
        (_, 16) => "lm",
        _ => "lm-int8",
    }
}

/// LM precision matching the weights on disk (or the default for this platform before download).
fn lm_bits(models: &Path) -> u8 {
    let has = |d: &str| models.join(d).is_dir();
    if cfg!(target_os = "macos") {
        // MLX quantises in memory from its own folders or the original checkpoint; 4 is its default.
        return if has("lm-mlx-8bit") { 8 } else { 4 };
    }
    if has("lm-int8") {
        8
    } else if has("lm-int4") {
        4
    } else if has("lm") {
        16
    } else {
        8
    }
}

/// A progress fact from the engine, already reduced to what the UI needs.
#[derive(Debug, Clone)]
pub enum FlashEvent {
    /// Raw fact; `job` is the computation id when the fact belongs to one.
    Fact { job: Option<String>, kind: String, body: Value },
    /// The engine process exited.
    Exited,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>;

pub struct FlashEngine {
    /// Kills the process tree if the engine is dropped without `shutdown`. First field: dropped first.
    tree: std::sync::Mutex<process::TreeGuard>,
    child: Mutex<Option<Child>>,
    /// False once the engine's stdout closed, i.e. the process is gone.
    alive: Arc<AtomicBool>,
    pid: u32,
    stdin: Arc<Mutex<ChildStdin>>,
    /// True once the process tree was killed. Held while doing it, and before the child is waited for:
    /// after that its pid can be another process.
    killed: Arc<Mutex<bool>>,
    pending: Pending,
    next_request: AtomicU64,
    events: broadcast::Sender<FlashEvent>,
    out: PathBuf,
}

impl FlashEngine {
    /// Start the engine. It begins loading the models at once; use `wait_ready`.
    pub async fn spawn(cfg: &FlashConfig) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&cfg.out)?;
        if let Some(dir) = cfg.log_file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let log = std::fs::OpenOptions::new().create(true).append(true).open(&cfg.log_file)?;
        let mut cmd = Command::new(&cfg.python);
        cmd.arg("-I")
            .args(["-m", "acemusic.engine"])
            .arg("--out")
            .arg(&cfg.out)
            .arg("--models")
            .arg(&cfg.models)
            .args(["--bits", &cfg.bits.to_string()])
            .args(&cfg.extra_args)
            .env("PYTHONUNBUFFERED", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log))
            .kill_on_drop(true);
        process::isolate(&mut cmd);
        let mut child = cmd.spawn().with_context(|| format!("spawn {}", cfg.python.display()))?;
        let pid = child.id().unwrap_or(0);
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        // Before the line below: what the engine starts has to be in the same job object.
        let tree = process::TreeGuard::new(&child);
        if cfg!(windows) {
            // The engine waits for this line before starting on Windows.
            stdin.write_all(b"{\"op\":\"supervised\"}\n").await?;
            stdin.flush().await?;
        }
        let (events, _) = broadcast::channel(1024);
        let pending: Pending = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let killed = Arc::new(Mutex::new(false));
        let engine = Arc::new(Self {
            tree: std::sync::Mutex::new(tree),
            child: Mutex::new(Some(child)),
            alive: alive.clone(),
            pid,
            stdin: Arc::new(Mutex::new(stdin)),
            killed: killed.clone(),
            pending: pending.clone(),
            next_request: AtomicU64::new(1),
            events: events.clone(),
            out: cfg.out.clone(),
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    tracing::warn!("engine: non-JSON line: {line}");
                    continue;
                };
                if let Some(req) = msg.get("request").and_then(Value::as_u64) {
                    if let Some(tx) = pending.lock().await.remove(&req) {
                        let res = match msg.get("error") {
                            Some(e) => Err(anyhow!("engine: {}", e.as_str().unwrap_or("error"))),
                            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(res);
                    }
                    continue;
                }
                let kind = msg.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
                let job = msg.get("job").and_then(Value::as_str).map(str::to_string);
                let _ = events.send(FlashEvent::Fact { job, kind, body: msg });
            }
            // Before draining: `request` checks it after queuing, so no request waits forever.
            alive.store(false, Ordering::SeqCst);
            for (_, tx) in pending.lock().await.drain() {
                let _ = tx.send(Err(anyhow!("engine exited")));
            }
            let _ = events.send(FlashEvent::Exited);
            // After a crash its vLLM child lives on and keeps the VRAM.
            kill_once(&killed, pid).await;
        });
        Ok(engine)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<FlashEvent> {
        self.events.subscribe()
    }

    pub async fn request(&self, op: &str, data: Value) -> Result<Value> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        if !self.is_alive() {
            self.pending.lock().await.remove(&id);
            bail!("engine exited");
        }
        let line = json!({"version": PROTOCOL, "op": op, "request": id, "data": data}).to_string();
        // In a task of its own: a request that is dropped half-way (a cancel) must not leave half a line.
        let stdin = self.stdin.clone();
        let write = tokio::spawn(async move {
            let mut stdin = stdin.lock().await;
            stdin.write_all(line.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.flush().await
        });
        write.await??;
        rx.await.map_err(|_| anyhow!("engine exited"))?
    }

    /// Poll `hello` until the models are loaded. Calls `on_status` with the readiness text.
    pub async fn wait_ready(&self, mut on_status: impl FnMut(&str)) -> Result<Value> {
        loop {
            let hello = self.request("hello", json!({})).await?;
            let info = hello.get("info").cloned().unwrap_or(Value::Null);
            let readiness = info.get("readiness").and_then(Value::as_str).unwrap_or("?").to_string();
            on_status(&readiness);
            match readiness.as_str() {
                "ready" => return Ok(info),
                "failed" => bail!("engine failed to load the models (see flash-engine.log)"),
                _ => tokio::time::sleep(Duration::from_secs(2)).await,
            }
        }
    }

    /// Let the engine validate a request and fill in its defaults.
    pub async fn normalize(&self, input: Value) -> Result<Value> {
        let norm = self.request("normalize", input).await?;
        norm.get("options").cloned().context("normalize: no options")
    }

    /// Start one computation, from scratch or from a checkpoint in its session folder.
    pub async fn start(&self, id: &str, options: &Value, checkpoint: Option<&str>) -> Result<()> {
        let mut job = json!({"id": id, "attempt": 1, "options": options});
        if let Some(c) = checkpoint {
            job["checkpoint"] = json!(c);
        }
        self.request("start", json!({"jobs": [job]})).await.map(|_| ())
    }

    /// Make computation `id` from the first `seconds` of the finished one in the session folder
    /// `source`. Returns the options and checkpoint to start it with.
    pub async fn fork(&self, source: &str, options: &Value, seconds: f64, seed: i64, id: &str) -> Result<(Value, String)> {
        let source = json!({"id": source, "attempt": 1, "options": options, "checkpoint": CHECKPOINT});
        let res = self
            .request("retake", json!({"source": source, "id": id, "attempt": 1, "seed": seed, "seconds": seconds}))
            .await?;
        let checkpoint = res["checkpoint"].as_str().context("retake: no checkpoint")?.to_string();
        Ok((res["options"].clone(), checkpoint))
    }

    pub async fn cancel(&self, id: &str) -> Result<()> {
        self.request("cancel", json!({"id": id, "attempt": 1})).await.map(|_| ())
    }

    /// Raw stereo f32 (interleaved, 48 kHz) of a computation.
    pub fn audio_path(&self, id: &str) -> PathBuf {
        self.out.join("versions").join(id).join("audio.f32")
    }

    pub fn session_dir(&self, id: &str) -> PathBuf {
        self.out.join("versions").join(id)
    }

    /// Stop the engine and everything it started, so its VRAM is freed.
    pub async fn shutdown(&self) {
        let mut guard = self.child.lock().await;
        let Some(mut child) = guard.take() else { return };
        // The engine never exits by itself here (its vLLM child keeps it), so wait briefly. Not with
        // `child.wait()`: that would give its pid away before the tree is killed.
        let ask = async {
            {
                let mut stdin = self.stdin.lock().await;
                let _ = stdin.write_all(b"{\"version\":1,\"op\":\"shutdown\"}\n").await;
                let _ = stdin.flush().await;
            }
            while self.is_alive() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), ask).await;
        // The vLLM grandchild survives its parent, so always clean the whole group.
        kill_once(&self.killed, self.pid).await;
        let _ = child.kill().await;
        let _ = child.wait().await;
        self.tree.lock().unwrap().disarm();
    }
}

/// Kill the engine's tree, unless that was done: by `shutdown`, or when its stdout closed.
async fn kill_once(killed: &Mutex<bool>, pid: u32) {
    let mut killed = killed.lock().await;
    if !*killed {
        process::terminate_tree(pid).await;
        *killed = true;
    }
}

impl Drop for FlashEngine {
    fn drop(&mut self) {
        // The guard kills the tree right after this: nothing is left for the task that reads stdout.
        if let Ok(mut killed) = self.killed.try_lock() {
            *killed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_of_another_precision_do_not_count() {
        let models = std::env::temp_dir().join(format!("studio-weights-{}", uuid::Uuid::new_v4().simple()));
        let add = |folder: &str| {
            std::fs::create_dir_all(models.join(folder)).unwrap();
            std::fs::write(models.join(folder).join("config.json"), "{}").unwrap();
        };
        let ready = |bits, custom_models| {
            let none = PathBuf::new;
            FlashConfig { python: none(), models: models.clone(), out: none(), bits, log_file: none(), extra_args: vec![], custom_python: false, custom_models }.weights_ready()
        };
        let (eight, four) = (lm_folder(8), lm_folder(4));
        add("dit");
        add(eight);
        assert!(!ready(8, false), "the download has not finished");
        std::fs::write(models.join(".studio-complete"), format!("{eight}\n")).unwrap();
        assert!(ready(8, false) && !ready(4, false) && ready(4, true));
        // Half a download of the other one.
        add(four);
        assert!(!ready(4, false));
        std::fs::write(models.join(".studio-complete"), format!("{eight}\n{four}\n")).unwrap();
        assert!(ready(4, false) && ready(8, false));
        std::fs::remove_dir_all(models).unwrap();
    }
}
