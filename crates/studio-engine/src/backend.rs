//! Pluggable music models. studiod only talks to `dyn MusicBackend`; each model family has an
//! adapter. Today: the `acemusic` engine, which runs ACE Music Flash (default) and, through
//! launch flags, other model families. A completely different open model gets its own adapter
//! implementing this trait.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use studio_core::{GenerateRequest, ModelInfo};
use tokio::sync::Mutex;

use crate::flash::{FlashConfig, FlashEngine, FlashEvent};

/// Progress report: a stage name and a 0..1 fraction when known.
pub type ProgressFn = Box<dyn FnMut(&str, Option<f32>) + Send>;

#[derive(Debug, Clone)]
pub struct GeneratedAudio {
    pub seed: Option<i64>,
    pub plan: Value,
    pub duration_secs: f64,
}

#[async_trait]
pub trait MusicBackend: Send + Sync {
    fn info(&self) -> ModelInfo;
    fn is_loaded(&self) -> bool;
    /// Load into the GPU (no-op if loaded).
    async fn load(&self, progress: &mut ProgressFn) -> Result<()>;
    /// Generate one piece of audio and write it to `wav` (48 kHz stereo 16-bit).
    async fn generate(&self, req: &GenerateRequest, wav: &Path, progress: ProgressFn) -> Result<GeneratedAudio>;
    /// Cancel the running generation, if any.
    async fn cancel(&self) -> Result<()>;
    /// Free the GPU completely.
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
    engine: Mutex<Option<Arc<FlashEngine>>>,
    running: Mutex<Option<String>>,
    loaded: std::sync::atomic::AtomicBool,
    /// Why the engine/weights were not found (shown to the user).
    missing: Option<String>,
}

impl AceEngineBackend {
    pub fn new(variant: AceVariant, cfg: Option<FlashConfig>) -> Self {
        Self {
            variant,
            cfg,
            engine: Mutex::new(None),
            running: Mutex::new(None),
            loaded: false.into(),
            missing: None,
        }
    }

    async fn engine(&self, progress: &mut ProgressFn) -> Result<Arc<FlashEngine>> {
        let mut slot = self.engine.lock().await;
        if let Some(e) = slot.as_ref() {
            return Ok(e.clone());
        }
        let Some(mut cfg) = self.cfg.clone() else {
            bail!("music worker not found (expected worker/music/pyproject.toml or STUDIO_FLASH_PYTHON)");
        };
        if !self.variant.is_available(&cfg) {
            bail!("{} is not installed", self.variant.name());
        }
        cfg.ensure_ready(progress).await?;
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
        progress("loading model", None);
        tracing::info!("loading {} (python {})", self.variant.name(), cfg.python.display());
        let engine = FlashEngine::spawn(&cfg).await?;
        let started = std::time::Instant::now();
        let waited = engine
            .wait_ready(|r| tracing::debug!("engine readiness: {r} ({:.0}s)", started.elapsed().as_secs_f32()))
            .await;
        if let Err(e) = waited {
            engine.shutdown().await;
            return Err(e);
        }
        tracing::info!("model loaded: {} ready in {:.0}s", self.variant.name(), started.elapsed().as_secs_f32());
        self.loaded.store(true, std::sync::atomic::Ordering::SeqCst);
        *slot = Some(engine.clone());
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

    fn is_loaded(&self) -> bool {
        self.loaded.load(std::sync::atomic::Ordering::SeqCst)
    }

    async fn load(&self, progress: &mut ProgressFn) -> Result<()> {
        self.engine(progress).await.map(|_| ())
    }

    async fn generate(&self, req: &GenerateRequest, wav: &Path, mut progress: ProgressFn) -> Result<GeneratedAudio> {
        let engine = self.engine(&mut progress).await?;
        let mut events = engine.subscribe();
        let (id, options) = engine.start(engine_input(req)).await?;
        *self.running.lock().await = Some(id.clone());
        let mut seed = options.get("seed").and_then(Value::as_i64);
        let mut plan = Value::Null;
        // Music tokens run at 25 per second of audio.
        let mut expected_tokens = req.duration.map(|d| d * 25.0);
        progress("plan", None);
        let outcome = loop {
            let ev = match events.recv().await {
                Ok(ev) => ev,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break "engine exited".to_string(),
            };
            let (job, kind, body) = match ev {
                FlashEvent::Exited => break "engine exited".to_string(),
                FlashEvent::Fact { job, kind, body } => (job, kind, body),
            };
            if job.as_deref() != Some(id.as_str()) {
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
        *self.running.lock().await = None;
        if outcome != "complete" {
            bail!("generation {outcome}");
        }
        progress("writing audio", Some(1.0));
        let raw = engine.audio_path(&id);
        let wav = wav.to_path_buf();
        let duration_secs = tokio::task::spawn_blocking(move || crate::audio::f32_to_wav(&raw, &wav))
            .await
            .context("wav writer")??;
        // The engine keeps checkpoints per computation; we keep only our WAV.
        let _ = std::fs::remove_dir_all(engine.session_dir(&id));
        Ok(GeneratedAudio { seed, plan, duration_secs })
    }

    async fn cancel(&self) -> Result<()> {
        let id = self.running.lock().await.clone();
        let engine = self.engine.lock().await.clone();
        if let (Some(id), Some(engine)) = (id, engine) {
            engine.cancel(&id).await?;
        }
        Ok(())
    }

    async fn unload(&self) {
        if let Some(engine) = self.engine.lock().await.take() {
            tracing::info!("unloading {}", self.variant.name());
            engine.shutdown().await;
            tracing::info!("unloaded {}", self.variant.name());
        }
        self.loaded.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}
