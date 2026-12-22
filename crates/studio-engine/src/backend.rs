//! Pluggable music models. studiod only talks to `dyn MusicBackend`; each model family has an
//! adapter. Today: the `acemusic` engine, which runs ACE Music Flash (default) and, through
//! launch flags, other model families. A completely different open model gets its own adapter
//! implementing this trait.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use studio_core::{GenerateRequest, ModelInfo, ModelState};
use tokio_util::sync::CancellationToken;

use crate::flash::{CHECKPOINT, FlashConfig, FlashEngine, FlashEvent};

/// Progress report: a stage name and a 0..1 fraction when known.
pub type ProgressFn = Box<dyn FnMut(&str, Option<f32>) + Send>;

/// The error of work that stopped because its `CancellationToken` was cancelled.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

#[derive(Debug, Clone)]
pub struct GeneratedAudio {
    pub seed: Option<i64>,
    pub plan: Value,
    pub duration_secs: f64,
}

pub struct Retake {
    pub song_id: String,
    pub audio: PathBuf,
    /// Folder with the files `generate` left next to that audio.
    pub song_dir: PathBuf,
    pub from_secs: f64,
    pub seed: i64,
}

/// What a later retake needs, next to the song's WAV (~15 KB per second of music): the engine's
/// checkpoint and the options it belongs to. The audio is rebuilt from the WAV.
const RETAKE_CHECKPOINT: &str = "retake.npz";
const RETAKE_OPTIONS: &str = "retake.json";

/// Whether the song in this folder can be retaken.
pub fn can_retake(song_dir: &Path) -> bool {
    [RETAKE_CHECKPOINT, RETAKE_OPTIONS].iter().all(|f| song_dir.join(f).is_file())
}

#[async_trait]
pub trait MusicBackend: Send + Sync {
    fn info(&self) -> ModelInfo;
    /// Whether the model is in GPU memory. Must notice when its process died.
    fn state(&self) -> ModelState;
    fn is_loaded(&self) -> bool {
        self.state() == ModelState::Ready
    }
    /// Generate one piece of audio and write it to `wav` (48 kHz stereo 16-bit; FLAC or WAV by the name), loading the model
    /// first if needed. Cancelling `cancel` stops it at any point, setup, download and load
    /// included, with a `Cancelled` error.
    async fn generate(
        &self,
        req: &GenerateRequest,
        wav: &Path,
        progress: ProgressFn,
        cancel: &CancellationToken,
    ) -> Result<GeneratedAudio>;
    /// A new take of a song this model made: the same up to `take.from_secs`, different after.
    async fn retake(&self, _take: &Retake, _wav: &Path, _progress: ProgressFn, _cancel: &CancellationToken) -> Result<GeneratedAudio> {
        bail!("{} cannot continue a song", self.info().name)
    }
    /// Free the GPU completely. Not while `generate` runs: cancel that first.
    async fn unload(&self);
}

/// Every model we know about, in picker order. The first available one is the default.
pub fn catalog() -> Vec<Arc<dyn MusicBackend>> {
    let (base, why) = match FlashConfig::discover() {
        Ok(c) => (Some(c), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let mut out: Vec<Arc<dyn MusicBackend>> = Vec::new();
    for variant in [AceVariant::Flash, AceVariant::Step15Turbo] {
        let mut b = AceEngineBackend::new(variant, base.clone());
        b.missing = why.clone();
        out.push(Arc::new(b));
    }
    out
}

/// Model families the `acemusic` engine package can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AceVariant {
    /// ACE Music V1 Flash: LM plan → (ABC score) → music tokens → DiT → decoder.
    Flash,
    /// ACE-Step 1.5 turbo (different weights; supports multitrack "add a layer" later).
    Step15Turbo,
}

impl AceVariant {
    fn id(self) -> &'static str {
        match self {
            Self::Flash => "ace-music-flash",
            Self::Step15Turbo => "ace-step-1.5-turbo",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Flash => "ACE Music V1 Flash",
            Self::Step15Turbo => "ACE-Step 1.5 (turbo)",
        }
    }
    fn extra_args(self) -> Vec<String> {
        match self {
            Self::Flash => vec![],
            Self::Step15Turbo => vec!["--step-dit".into(), "turbo".into()],
        }
    }
    /// Whether this variant can run (either already on disk or auto-provisioned on first use).
    fn is_available(self, cfg: &FlashConfig) -> bool {
        match self {
            Self::Flash => {
                // Auto-provisioned via worker/music + Hugging Face unless user explicitly overrode
                // paths to something missing.
                (!cfg.custom_python || cfg.runtime_ready()) && (!cfg.custom_models || cfg.weights_ready())
            }
            // Not wired yet: needs its weights downloaded and an end-to-end test.
            Self::Step15Turbo => false,
        }
    }
}

pub struct AceEngineBackend {
    variant: AceVariant,
    cfg: Option<FlashConfig>,
    /// Locked only for an instant, never across an await. May hold an engine that died.
    engine: Mutex<Option<Arc<FlashEngine>>>,
    loading: AtomicBool,
    /// Why the engine/weights were not found (shown to the user).
    missing: Option<String>,
}

impl AceEngineBackend {
    pub fn new(variant: AceVariant, cfg: Option<FlashConfig>) -> Self {
        Self {
            variant,
            cfg,
            engine: Mutex::new(None),
            loading: false.into(),
            missing: None,
        }
    }

    /// The running engine; starts it (setup, download, load) if there is none or it died.
    async fn engine(&self, progress: &mut ProgressFn, cancel: &CancellationToken) -> Result<Arc<FlashEngine>> {
        let current = self.engine.lock().unwrap().clone();
        if let Some(e) = current {
            if e.is_alive() {
                return Ok(e);
            }
            tracing::warn!("the {} engine died; starting a new one", self.variant.name());
            self.unload().await;
        }
        let Some(mut cfg) = self.cfg.clone() else {
            bail!("music worker not found (expected worker/music/pyproject.toml or STUDIO_FLASH_PYTHON)");
        };
        if !self.variant.is_available(&cfg) {
            bail!("{} is not installed", self.variant.name());
        }
        // Dropping `ensure_ready` kills the setup or download it was running.
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Cancelled.into()),
            ready = cfg.ensure_ready(progress) => ready?,
        }
        let mut extra_args = self.variant.extra_args();
        // The engine budgets the card as if it were alone (12 GB card: 1 GiB LM cache). When the
        // desktop already holds a lot of VRAM that ran out of memory at warm-up, so step down to
        // the 10 GB plan's 512 MiB cache. STUDIO_FLASH_KV_MIB forces a value.
        let kv_mib = std::env::var("STUDIO_FLASH_KV_MIB").ok().and_then(|v| v.parse::<u64>().ok()).or_else(|| {
            let (free, total) = crate::gpu::vram_mib()?;
            let used_by_others = total.saturating_sub(free);
            (total <= 12_800 && used_by_others > 600).then_some(512)
        });
        if let Some(kv) = kv_mib {
            tracing::info!("GPU already in use by other apps ({:?}); engine LM cache = {kv} MiB", crate::gpu::vram_mib());
            extra_args.extend(["--kv-cache-memory-bytes".to_string(), (kv << 20).to_string()]);
        }
        let cfg = FlashConfig { extra_args, ..cfg };
        self.loading.store(true, Ordering::SeqCst);
        progress("loading model", None);
        let started = self.start_engine(&cfg, cancel).await;
        self.loading.store(false, Ordering::SeqCst);
        started
    }

    async fn start_engine(&self, cfg: &FlashConfig, cancel: &CancellationToken) -> Result<Arc<FlashEngine>> {
        tracing::info!("loading {} (python {})", self.variant.name(), cfg.python.display());
        let engine = FlashEngine::spawn(cfg).await?;
        let started = std::time::Instant::now();
        let ready = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Cancelled.into()),
            ready = engine.wait_ready(|r| tracing::debug!("engine readiness: {r} ({:.0}s)", started.elapsed().as_secs_f32())) => ready,
        };
        if let Err(e) = ready {
            engine.shutdown().await;
            return Err(e);
        }
        tracing::info!("model loaded: {} ready in {:.0}s", self.variant.name(), started.elapsed().as_secs_f32());
        *self.engine.lock().unwrap() = Some(engine.clone());
        Ok(engine)
    }
}

/// Build the engine's request JSON from ours.
fn engine_input(req: &GenerateRequest) -> Value {
    let mut v = json!({
        "caption": req.caption,
        "lyrics": req.lyrics.clone().unwrap_or_default(),
        // No ABC score stage for now: faster. (Needed later for MIDI export.)
        "abc": false,
    });
    if let Some(d) = req.duration {
        v["duration"] = json!(d);
    }
    if let Some(b) = req.bpm {
        v["bpm"] = json!(b);
    }
    if let Some(k) = req.keyscale.as_ref().filter(|k| !k.trim().is_empty()) {
        v["keyscale"] = json!(k);
    }
    if let Some(s) = req.seed {
        v["seed"] = json!(s);
    }
    v
}

#[async_trait]
impl MusicBackend for AceEngineBackend {
    fn info(&self) -> ModelInfo {
        let available = self.cfg.as_ref().is_some_and(|c| self.variant.is_available(c));
        ModelInfo {
            id: self.variant.id().into(),
            name: self.variant.name().into(),
            available,
            loaded: self.is_loaded(),
            note: (!available).then(|| match (&self.missing, self.variant) {
                (_, AceVariant::Step15Turbo) => "not wired up yet".to_string(),
                (Some(why), _) => why.clone(),
                (None, _) => "weights not found".to_string(),
            }),
        }
    }

    fn state(&self) -> ModelState {
        if self.engine.lock().unwrap().as_ref().is_some_and(|e| e.is_alive()) {
            ModelState::Ready
        } else if self.loading.load(Ordering::SeqCst) {
            ModelState::Loading
        } else {
            ModelState::Unloaded
        }
    }

    async fn generate(
        &self,
        req: &GenerateRequest,
        wav: &Path,
        mut progress: ProgressFn,
        cancel: &CancellationToken,
    ) -> Result<GeneratedAudio> {
        let engine = self.engine(&mut progress, cancel).await?;
        let options = or_cancelled(cancel, engine.normalize(engine_input(req))).await?;
        let id = new_session();
        compute(&engine, &id, &options, None, req.duration, wav, progress, cancel).await
    }

    async fn retake(&self, take: &Retake, wav: &Path, mut progress: ProgressFn, cancel: &CancellationToken) -> Result<GeneratedAudio> {
        let options: Value = serde_json::from_slice(&std::fs::read(take.song_dir.join(RETAKE_OPTIONS)).context("this song cannot be retaken")?)?;
        let engine = self.engine(&mut progress, cancel).await?;
        progress("preparing the retake", None);
        // The engine wants the finished song in a session folder of its own.
        let source = new_session();
        let dir = SessionDir(engine.session_dir(&source));
        std::fs::create_dir_all(&dir.0)?;
        std::fs::copy(take.song_dir.join(RETAKE_CHECKPOINT), dir.0.join(CHECKPOINT)).context("this song cannot be retaken")?;
        let (audio, raw) = (take.audio.clone(), engine.audio_path(&source));
        tokio::task::spawn_blocking(move || crate::audio::to_f32(&audio, &raw)).await??;
        let id = new_session();
        // The engine makes this folder: gone again if we stop in between.
        let _new = SessionDir(engine.session_dir(&id));
        let (options, checkpoint) = or_cancelled(cancel, engine.fork(&source, &options, take.from_secs, take.seed, &id)).await?;
        drop(dir);
        compute(&engine, &id, &options, Some(&checkpoint), None, wav, progress, cancel).await
    }

    async fn unload(&self) {
        let engine = self.engine.lock().unwrap().take();
        if let Some(engine) = engine {
            tracing::info!("unloading {}", self.variant.name());
            engine.shutdown().await;
            tracing::info!("unloaded {}", self.variant.name());
        }
    }
}

/// The result of `work`, unless `cancel` comes first.
async fn or_cancelled<T>(cancel: &CancellationToken, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Cancelled.into()),
        res = work => res,
    }
}

/// How long the engine may take to stop a computation. It does so at its next step, within seconds.
const STOPS_WITHIN: Duration = Duration::from_secs(15);

fn new_session() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// An engine session folder (it holds the whole song as raw audio), removed when done with.
struct SessionDir(PathBuf);

impl Drop for SessionDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `compute_until_stopped`, but a cancel always ends it: an engine that does not stop in time is shut down
/// (the next generation starts a new one), or it would block every job after this one.
#[allow(clippy::too_many_arguments)]
async fn compute(
    engine: &FlashEngine,
    id: &str,
    options: &Value,
    checkpoint: Option<&str>,
    duration: Option<f64>,
    wav: &Path,
    progress: ProgressFn,
    cancel: &CancellationToken,
) -> Result<GeneratedAudio> {
    if cancel.is_cancelled() {
        return Err(Cancelled.into());
    }
    let hangs = async {
        cancel.cancelled().await;
        tokio::time::sleep(STOPS_WITHIN).await;
    };
    tokio::select! {
        made = compute_until_stopped(engine, id, options, checkpoint, duration, wav, progress, cancel) => made,
        _ = hangs => {
            tracing::warn!("the engine did not stop within {} s: shutting it down", STOPS_WITHIN.as_secs());
            engine.shutdown().await;
            Err(Cancelled.into())
        }
    }
}

/// Run one computation to its end and write its audio to `wav`, with the retake files beside it.
#[allow(clippy::too_many_arguments)]
async fn compute_until_stopped(
    engine: &FlashEngine,
    id: &str,
    options: &Value,
    checkpoint: Option<&str>,
    duration: Option<f64>,
    wav: &Path,
    mut progress: ProgressFn,
    cancel: &CancellationToken,
) -> Result<GeneratedAudio> {
    // The engine keeps everything per computation; we take what we need out of it.
    let session = SessionDir(engine.session_dir(id));
    let mut events = engine.subscribe();
    engine.start(id, options, checkpoint).await?;
    let mut seed = options.get("seed").and_then(Value::as_i64);
    let mut plan = Value::Null;
    // Music tokens run at 25 per second of audio.
    let mut expected_tokens = duration.map(|d| d * 25.0);
    progress("plan", None);
    let mut cancel_sent = false;
    let outcome = loop {
        let ev = tokio::select! {
            _ = cancel.cancelled(), if !cancel_sent => {
                // The engine stops at its next step and reports the job as finished.
                cancel_sent = true;
                let _ = engine.cancel(id).await;
                continue;
            }
            ev = events.recv() => ev,
        };
        let ev = match ev {
            Ok(ev) => ev,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => break "engine exited".to_string(),
        };
        let (job, kind, body) = match ev {
            FlashEvent::Exited => break "engine exited".to_string(),
            FlashEvent::Fact { job, kind, body } => (job, kind, body),
        };
        if job.as_deref() != Some(id) {
            continue;
        }
        match kind.as_str() {
            "started" => seed = body.get("seed").and_then(Value::as_i64).or(seed),
            "finished" => break body.get("outcome").and_then(Value::as_str).unwrap_or("?").to_string(),
            "progress" => {
                let data = body.get("data").cloned().unwrap_or(Value::Null);
                match data.get("event").and_then(Value::as_str) {
                    Some("metadata") => {
                        plan = data.get("metadata").cloned().unwrap_or(Value::Null);
                        if expected_tokens.is_none() {
                            expected_tokens = plan.get("duration").and_then(Value::as_f64).map(|d| d * 25.0);
                        }
                    }
                    Some("lm_progress") => {
                        let stage = data.get("stage").and_then(Value::as_str).unwrap_or("");
                        let tokens = data.get("tokens").and_then(Value::as_f64).unwrap_or(0.0);
                        if stage == "music" {
                            let frac = expected_tokens.map(|t| (tokens / t).min(0.99) as f32);
                            progress("music", frac);
                        } else {
                            progress(stage, None);
                        }
                    }
                    Some("error") => {
                        tracing::warn!("engine error: {}", data.get("message").cloned().unwrap_or_default());
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    };
    match outcome.as_str() {
        "complete" => {}
        // "paused" is the engine's word for a cancelled computation.
        _ if cancel.is_cancelled() || outcome == "paused" => return Err(Cancelled.into()),
        "engine exited" => bail!("the music engine stopped unexpectedly (see flash-engine.log); the next generation restarts it"),
        _ => bail!("generation {outcome}"),
    }
    progress("writing audio", Some(1.0));
    let (raw, to) = (engine.audio_path(id), wav.to_path_buf());
    let duration_secs = tokio::task::spawn_blocking(move || crate::audio::from_f32(&raw, &to)).await.context("audio writer")??;
    // Without these the song is fine, it just can't be retaken.
    let dir = wav.parent().unwrap_or(Path::new("."));
    let saved = std::fs::copy(session.0.join(CHECKPOINT), dir.join(RETAKE_CHECKPOINT))
        .and_then(|_| std::fs::write(dir.join(RETAKE_OPTIONS), options.to_string()));
    if let Err(e) = saved {
        tracing::warn!("no checkpoint to retake this song from: {e}");
    }
    Ok(GeneratedAudio { seed, plan, duration_secs })
}
