//! Jobs, the one-at-a-time GPU queue, and the on-disk library.

use anyhow::{Context, Result, bail};
use std::path::Path;
use std::sync::Arc;
use studio_core::*;
use studio_engine::MusicBackend;
use tokio::sync::{RwLock, broadcast, mpsc};

pub struct AppState {
    pub backends: Vec<Arc<dyn MusicBackend>>,
    pub jobs: RwLock<Vec<Job>>,
    pub generations: RwLock<Vec<Generation>>,
    pub projects: RwLock<Vec<Project>>,
    pub events: broadcast::Sender<Event>,
    queue: mpsc::UnboundedSender<String>,
    /// Id of the job the worker is running.
    running: RwLock<Option<String>>,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new() -> Result<(Shared, mpsc::UnboundedReceiver<String>)> {
        for dir in [paths::generations_dir(), paths::projects_dir(), paths::logs_dir()] {
            std::fs::create_dir_all(dir)?;
        }
        let (queue, rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(1024);
        let state = Arc::new(Self {
            backends: studio_engine::catalog(),
            jobs: RwLock::default(),
            generations: RwLock::new(load_all(&paths::generations_dir(), "meta.json")),
            projects: RwLock::new(load_all(&paths::projects_dir(), "project.json")),
            events,
            queue,
            running: RwLock::default(),
        });
        Ok((state, rx))
    }

    pub fn models(&self) -> Vec<ModelInfo> {
        self.backends.iter().map(|b| b.info()).collect()
    }

    pub fn model_state(&self) -> ModelState {
        if self.backends.iter().any(|b| b.is_loaded()) { ModelState::Ready } else { ModelState::Unloaded }
    }

    fn backend(&self, id: Option<&str>) -> Result<Arc<dyn MusicBackend>> {
        let found = match id {
            Some(id) => self.backends.iter().find(|b| b.info().id == id),
            None => self.backends.iter().find(|b| b.info().available),
        };
        let b = found.with_context(|| format!("unknown music model {id:?}"))?;
        if !b.info().available {
            bail!("{} is not installed", b.info().name);
        }
        Ok(b.clone())
    }

    pub async fn submit(&self, spec: JobSpec) -> Result<Job> {
        match &spec {
            JobSpec::Generate(r) => {
                if r.caption.trim().is_empty() {
                    bail!("caption is required");
                }
                self.backend(r.model.as_deref())?;
            }
            JobSpec::Import(r) => match &r.source {
                ImportSource::Path(p) if !p.is_file() => bail!("no such file: {}", p.display()),
                ImportSource::Generation(id) if self.generation(id).await.is_none() => {
                    bail!("no such generation: {id}")
                }
                _ => {}
            },
        }
        let job = Job {
            id: new_id(),
            spec,
            status: JobStatus::Queued,
            stage: "queued".into(),
            progress: None,
            error: None,
            result: None,
            created_at: now(),
        };
        tracing::info!("job {} queued: {}", job.id, serde_json::to_string(&job.spec).unwrap_or_default().chars().take(300).collect::<String>());
        self.jobs.write().await.insert(0, job.clone());
        let _ = self.events.send(Event::Job(job.clone()));
        let _ = self.queue.send(job.id.clone());
        Ok(job)
    }

    pub async fn job(&self, id: &str) -> Option<Job> {
        self.jobs.read().await.iter().find(|j| j.id == id).cloned()
    }

    pub async fn generation(&self, id: &str) -> Option<Generation> {
        self.generations.read().await.iter().find(|g| g.id == id).cloned()
    }

    async fn update(&self, id: &str, f: impl FnOnce(&mut Job)) -> Option<Job> {
        let mut jobs = self.jobs.write().await;
        let job = jobs.iter_mut().find(|j| j.id == id)?;
        f(job);
        let job = job.clone();
        drop(jobs);
        let _ = self.events.send(Event::Job(job.clone()));
        Some(job)
    }

    pub async fn cancel(&self, id: &str) -> Result<Job> {
        let job = self.job(id).await.context("no such job")?;
        match job.status {
            JobStatus::Queued => {
                Ok(self.update(id, |j| { j.status = JobStatus::Cancelled; j.stage = "cancelled".into(); }).await.unwrap())
            }
            JobStatus::Running => {
                if matches!(job.spec, JobSpec::Generate(_)) {
                    for b in &self.backends {
                        let _ = b.cancel().await;
                    }
                }
                Ok(job)
            }
            _ => Ok(job),
        }
    }

    pub async fn unload(&self) {
        for b in &self.backends {
            b.unload().await;
        }
        let _ = self.events.send(Event::Models { state: ModelState::Unloaded });
    }

    pub fn is_busy(&self) -> bool {
        self.running.try_read().map(|r| r.is_some()).unwrap_or(true)
    }

    /// The worker: one GPU job at a time, in order.
    pub async fn run_queue(self: Shared, mut rx: mpsc::UnboundedReceiver<String>) {
        while let Some(id) = rx.recv().await {
            let Some(job) = self.job(&id).await else { continue };
            if job.status != JobStatus::Queued {
                continue;
            }
            tracing::info!("job {id} running");
            *self.running.write().await = Some(id.clone());
            self.update(&id, |j| { j.status = JobStatus::Running; j.stage = "starting".into(); }).await;
            let res = match job.spec.clone() {
                JobSpec::Generate(req) => self.run_generate(&id, req).await,
                JobSpec::Import(req) => self.run_import(&id, req).await,
            };
            *self.running.write().await = None;
            match res {
                Ok(result) => {
                    tracing::info!("job {id} done -> {result}");
                    self.update(&id, |j| {
                        j.status = JobStatus::Done;
                        j.stage = "done".into();
                        j.progress = Some(1.0);
                        j.result = Some(result);
                    })
                    .await;
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    tracing::warn!("job {id} failed: {msg}");
                    let cancelled = msg.contains("cancel") || msg.contains("paused");
                    self.update(&id, |j| {
                        j.status = if cancelled { JobStatus::Cancelled } else { JobStatus::Failed };
                        j.stage = if cancelled { "cancelled".into() } else { "failed".into() };
                        j.error = Some(msg);
                    })
                    .await;
                }
            }
        }
    }

    /// Progress callback that updates the job, throttled to visible changes.
    fn progress(self: &Shared, id: &str) -> studio_engine::backend::ProgressFn {
        let state = self.clone();
        let id = id.to_string();
        let mut last: (String, i32) = (String::new(), -1);
        let handle = tokio::runtime::Handle::current();
        Box::new(move |stage: &str, frac: Option<f32>| {
            let pct = frac.map(|f| (f * 100.0) as i32).unwrap_or(-1);
            if last.0 == stage && last.1 == pct {
                return;
            }
            if last.0 != stage {
                tracing::info!("job {id} stage: {stage}");
            }
            last = (stage.to_string(), pct);
            let (state, id, stage) = (state.clone(), id.clone(), stage.to_string());
            if stage == "loading model" {
                let _ = state.events.send(Event::Models { state: ModelState::Loading });
            }
            handle.spawn(async move {
                state.update(&id, |j| { j.stage = stage; j.progress = frac; }).await;
            });
        })
    }

    async fn run_generate(self: &Shared, job_id: &str, req: GenerateRequest) -> Result<String> {
        let backend = self.backend(req.model.as_deref())?;
        // One model in VRAM at a time.
        for other in &self.backends {
            if other.info().id != backend.info().id && other.is_loaded() {
                other.unload().await;
            }
        }
        let id = new_id();
        let dir = paths::generations_dir().join(&id);
        std::fs::create_dir_all(&dir)?;
        let wav = dir.join("audio.wav");
        let out = backend.generate(&req, &wav, self.progress(job_id)).await;
        let _ = self.events.send(Event::Models { state: self.model_state() });
        let out = match out {
            Ok(o) => o,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let generation = Generation {
            id: id.clone(),
            title: title_from(&req.caption),
            request: req.clone(),
            seed: out.seed,
            model: backend.info().id,
            plan: out.plan,
            duration_secs: out.duration_secs,
            audio: wav,
            created_at: now(),
        };
        std::fs::write(dir.join("meta.json"), serde_json::to_vec_pretty(&generation)?)?;
        self.generations.write().await.insert(0, generation.clone());
        let _ = self.events.send(Event::GenerationAdded(generation));
        if req.then_import {
            self.submit(JobSpec::Import(ImportRequest { source: ImportSource::Generation(id.clone()) })).await?;
        }
        Ok(id)
    }

    async fn run_import(self: &Shared, job_id: &str, req: ImportRequest) -> Result<String> {
        let (input, origin, title) = match &req.source {
            ImportSource::Path(p) => (
                p.clone(),
                p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                p.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Imported".into()),
            ),
            ImportSource::Generation(gid) => {
                let g = self.generation(gid).await.context("no such generation")?;
                (g.audio.clone(), format!("generation:{gid}"), g.title.clone())
            }
        };
        // The music engine sizes itself to the whole GPU; separation needs ~1.5 GB.
        if self.backends.iter().any(|b| b.is_loaded()) && gpu_free_mib().is_none_or(|f| f < 2500) {
            tracing::info!("not enough free VRAM for separation; unloading the music model");
            self.unload().await;
        }
        let id = new_id();
        let dir = paths::projects_dir().join(&id);
        let sep = match studio_engine::stems::separate(&input, &dir, self.progress(job_id)).await {
            Ok(s) => s,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let project = Project {
            id: id.clone(),
            title,
            origin,
            source: sep.source,
            tracks: sep.tracks,
            duration_secs: sep.duration_secs,
            created_at: now(),
        };
        std::fs::write(dir.join("project.json"), serde_json::to_vec_pretty(&project)?)?;
        self.projects.write().await.insert(0, project.clone());
        let _ = self.events.send(Event::ProjectAdded(project));
        Ok(id)
    }
}

/// Free VRAM of GPU 0 in MiB, via nvidia-smi (Linux and Windows). None if unknown.
fn gpu_free_mib() -> Option<u32> {
    let out = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=memory.free", "--format=csv,noheader,nounits"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).lines().next()?.trim().parse().ok()
}

fn title_from(caption: &str) -> String {
    let t: String = caption.trim().chars().take(48).collect();
    if caption.trim().chars().count() > 48 { format!("{}…", t.trim_end()) } else { t }
}

fn load_all<T: serde::de::DeserializeOwned>(dir: &Path, file: &str) -> Vec<T> {
    let mut items: Vec<(std::time::SystemTime, T)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path().join(file);
            let modified = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?;
            let item = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
            Some((modified, item))
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.into_iter().map(|(_, i)| i).collect()
}
