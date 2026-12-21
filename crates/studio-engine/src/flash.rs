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
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, broadcast, oneshot};

use crate::process;

const PROTOCOL: u64 = 1;

#[derive(Debug, Clone)]
pub struct FlashConfig {
    /// Python of a venv that has the `acemusic` package (with its pytorch extras).
    pub python: PathBuf,
    /// Directory holding lm-int8/ (or lm-int4/...), dit/, decoder/.
    pub models: PathBuf,
    /// The engine's own output dir (it writes versions/<id>/audio.f32 there).
    pub out: PathBuf,
    /// LM weight bits (4, 8 or 16). 8 matches what is on disk here.
    pub bits: u8,
    /// Where the engine's stderr goes.
    pub log_file: PathBuf,
    /// Model-family launch flags, e.g. `--step-dit turbo`.
    pub extra_args: Vec<String>,
}

impl FlashConfig {
    /// Find the `acemusic` runtime and the weights. Default: what upstream's installer
    /// (`install.sh` / `install.ps1`, i.e. `acemusic setup` + `acemusic download`) or the official
    /// app put in `~/.local/share/acemusic/{runtime,models}`. Overrides: STUDIO_FLASH_PYTHON (or
    /// upstream's ACEMUSIC_PYTHON) for a from-source venv, STUDIO_FLASH_MODELS, STUDIO_FLASH_BITS.
    pub fn discover() -> Result<Self> {
        const HOW: &str = "install the ACE Music engine + weights with upstream's installer \
            (https://github.com/ACE-Music/ACE-Music-V1-Flash#install), or point STUDIO_FLASH_PYTHON \
            and STUDIO_FLASH_MODELS at a from-source install";
        let ace = acemusic_data_dir();
        let python = match std::env::var("STUDIO_FLASH_PYTHON").or_else(|_| std::env::var("ACEMUSIC_PYTHON")) {
            Ok(p) => PathBuf::from(p),
            Err(_) => find_runtime_python(&ace.join("runtime"))
                .with_context(|| format!("no acemusic Python runtime in {}: {HOW}", ace.join("runtime").display()))?,
        };
        let models = std::env::var("STUDIO_FLASH_MODELS")
            .map(PathBuf::from)
            .unwrap_or_else(|_| ace.join("models"));
        if !models.join("dit").join("config.json").is_file() {
            bail!("Flash weights not found in {}: {HOW}", models.display());
        }
        let bits = match std::env::var("STUDIO_FLASH_BITS").ok().and_then(|b| b.parse().ok()) {
            Some(b) => b,
            None => lm_bits(&models),
        };        Ok(Self {
            python,
            models,
            out: studio_core::paths::engine_dir(),
            bits,
            log_file: studio_core::paths::logs_dir().join("flash-engine.log"),
            extra_args: Vec::new(),
        })
    }
}

/// The acemusic data folder: `$XDG_DATA_HOME` or `~/.local/share/acemusic` on Linux **and macOS**
/// (the engine's own docs install there on Apple silicon too), `%LOCALAPPDATA%\acemusic` on Windows.
/// On macOS `~/Library/Application Support/acemusic` is also tried.
fn acemusic_data_dir() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if !cfg!(windows)
        && let Some(x) = std::env::var_os("XDG_DATA_HOME")
    {
        candidates.push(PathBuf::from(x).join("acemusic"));
    }
    // acemusic's package install uses ~/.local/share/acemusic on every OS (also %USERPROFILE% on Windows).
    if let Some(b) = directories::BaseDirs::new() {
        candidates.push(b.home_dir().join(".local").join("share").join("acemusic"));
    }
    if let Some(d) = directories::ProjectDirs::from("", "", "acemusic") {
        candidates.push(d.data_local_dir().to_path_buf());
    }
    candidates.iter().find(|d| d.join("runtime").is_dir()).or(candidates.first()).cloned().unwrap_or_else(|| PathBuf::from("acemusic"))
}

/// LM precision matching the weights `acemusic download` fetched for this machine.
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

fn find_runtime_python(runtime: &Path) -> Option<PathBuf> {
    let rel = if cfg!(windows) { "venv/Scripts/python.exe" } else { "venv/bin/python" };
    let mut found: Vec<PathBuf> = std::fs::read_dir(runtime)
        .ok()?
        .flatten()
        .map(|e| e.path().join(rel))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found.pop()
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
    child: Mutex<Option<Child>>,
    pid: u32,
    stdin: Mutex<ChildStdin>,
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
        if cfg!(windows) {
            // The engine waits for this line before starting on Windows.
            stdin.write_all(b"{\"op\":\"supervised\"}\n").await?;
            stdin.flush().await?;
        }
        let (events, _) = broadcast::channel(1024);
        let pending: Pending = Arc::default();
        let engine = Arc::new(Self {
            child: Mutex::new(Some(child)),
            pid,
            stdin: Mutex::new(stdin),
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
            for (_, tx) in pending.lock().await.drain() {
                let _ = tx.send(Err(anyhow!("engine exited")));
            }
            let _ = events.send(FlashEvent::Exited);
        });
        Ok(engine)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<FlashEvent> {
        self.events.subscribe()
    }

    pub async fn request(&self, op: &str, data: Value) -> Result<Value> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let line = json!({"version": PROTOCOL, "op": op, "request": id, "data": data}).to_string();
        {
            let mut stdin = self.stdin.lock().await;
            stdin.write_all(line.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.flush().await?;
        }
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

    /// Validate options with the engine, start one computation and return its id and options.
    pub async fn start(&self, input: Value) -> Result<(String, Value)> {
        let norm = self.request("normalize", input).await?;
        let options = norm.get("options").cloned().context("normalize: no options")?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.request(
            "start",
            json!({"jobs": [{"id": id, "attempt": 1, "options": options}]}),
        )
        .await?;
        Ok((id, options))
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
        {
            let mut stdin = self.stdin.lock().await;
            let _ = stdin.write_all(b"{\"version\":1,\"op\":\"shutdown\"}\n").await;
            let _ = stdin.flush().await;
        }
        // The engine never exits by itself here (its vLLM child keeps it), so wait briefly.
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        // The vLLM grandchild survives its parent, so always clean the whole group.
        process::terminate_tree(self.pid).await;
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}
