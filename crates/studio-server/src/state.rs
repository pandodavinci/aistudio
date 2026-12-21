//! Jobs, the one-at-a-time GPU queue, and the on-disk song library (`songs/<id>/`).

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use studio_core::*;
use studio_engine::MusicBackend;
use studio_engine::stems::AUDIO_FILE;
use tokio::sync::{RwLock, broadcast, mpsc};

pub struct AppState {
    pub backends: Vec<Arc<dyn MusicBackend>>,
    pub jobs: RwLock<Vec<Job>>,
    /// Newest first.
    pub songs: RwLock<Vec<Song>>,
    pub events: broadcast::Sender<Event>,
    queue: mpsc::UnboundedSender<String>,
    /// Id of the job the worker is running.
    running: RwLock<Option<String>>,
    /// When the last job finished (or the server started): drives the idle unload.
    last_activity: std::sync::Mutex<std::time::Instant>,
}

pub type Shared = Arc<AppState>;

/// The request conflicts with work in progress (HTTP 409).
#[derive(Debug)]
pub struct Conflict(pub String);

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Conflict {}

impl AppState {
    pub fn new() -> Result<(Shared, mpsc::UnboundedReceiver<String>)> {
        for dir in [paths::songs_dir(), paths::logs_dir()] {
            std::fs::create_dir_all(dir)?;
        }
        if let Err(e) = migrate() {
            tracing::warn!("migrating the old library failed: {e:#}");
        }
        let songs = load_songs();
        tracing::info!("{} songs ({} split)", songs.len(), songs.iter().filter(|s| s.is_split()).count());
        let (queue, rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(1024);
        let state = Arc::new(Self {
            backends: studio_engine::catalog(),
            jobs: RwLock::default(),
            songs: RwLock::new(songs),
            events,
            queue,
            running: RwLock::default(),
            last_activity: std::sync::Mutex::new(std::time::Instant::now()),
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

    pub async fn song(&self, id: &str) -> Option<Song> {
        self.songs.read().await.iter().find(|s| s.id == id).cloned()
    }

    /// A queued or running split of this song, if any.
    async fn pending_split(&self, song_id: &str) -> Option<Job> {
        self.jobs
            .read()
            .await
            .iter()
            .find(|j| {
                matches!(&j.spec, JobSpec::Split { song_id: s } if s == song_id)
                    && matches!(j.status, JobStatus::Queued | JobStatus::Running)
            })
            .cloned()
    }

    pub async fn submit(&self, spec: JobSpec) -> Result<Job> {
        let mut song_id = None;
        match &spec {
            JobSpec::Generate(r) => {
                if r.caption.trim().is_empty() {
                    bail!("caption is required");
                }
                self.backend(r.model.as_deref())?;
            }
            JobSpec::Import(r) => {
                if !r.path.is_file() {
                    bail!("no such file: {}", r.path.display());
                }
            }
            JobSpec::Split { song_id: id } => {
                let song = self.song(id).await.with_context(|| format!("no such song: {id}"))?;
                if song.is_split() {
                    return Err(Conflict(format!("{} is already split into tracks", song.title)).into());
                }
                if let Some(j) = self.pending_split(id).await {
                    return Err(Conflict(format!("already splitting this song (job {})", j.id)).into());
                }
                song_id = Some(id.clone());
            }
        }
        let job = Job {
            id: new_id(),
            spec,
            status: JobStatus::Queued,
            stage: "queued".into(),
            progress: None,
            error: None,
            song_id,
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

    /// Free the GPU when the music model has sat unused for `after` (no job running or queued).
    /// Matters most with no GUI (MCP only): nobody presses Unload, and the model holds ~12 GB.
    pub async fn idle_unloader(self: Shared, after: std::time::Duration) {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(15));
        loop {
            tick.tick().await;
            let idle = self.last_activity.lock().unwrap().elapsed();
            let queued = self.jobs.read().await.iter().any(|j| j.status == JobStatus::Queued);
            if idle >= after && !queued && !self.is_busy() && self.backends.iter().any(|b| b.is_loaded()) {
                tracing::info!("music model idle for {} min: unloading to free the GPU", idle.as_secs() / 60);
                self.unload().await;
            }
        }
    }

    /// Save a new or changed song and tell the clients.
    async fn put_song(&self, song: Song) -> Result<()> {
        write_song(&song)?;
        {
            let mut songs = self.songs.write().await;
            match songs.iter_mut().find(|s| s.id == song.id) {
                Some(s) => *s = song.clone(),
                None => songs.insert(0, song.clone()),
            }
        }
        tracing::info!("song {} saved: \"{}\" {:.0}s, {} tracks", song.id, song.title, song.duration_secs, song.tracks.len());
        let _ = self.events.send(Event::Song(song));
        Ok(())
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
                JobSpec::Split { song_id } => self.run_split(&id, &song_id).await,
            };
            *self.running.write().await = None;
            *self.last_activity.lock().unwrap() = std::time::Instant::now();
            match res {
                Ok(song_id) => {
                    tracing::info!("job {id} done -> song {song_id}");
                    self.update(&id, |j| {
                        j.status = JobStatus::Done;
                        j.stage = "done".into();
                        j.progress = Some(1.0);
                        j.song_id = Some(song_id);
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

    /// Progress callback that updates the job, throttled to visible changes. `music`: the job
    /// loads the music model (only then does "loading model" mean the GPU model is loading).
    fn progress(self: &Shared, id: &str, music: bool) -> studio_engine::backend::ProgressFn {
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
            if music && stage == "loading model" {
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
        let dir = paths::songs_dir().join(&id);
        std::fs::create_dir_all(&dir)?;
        let wav = dir.join(AUDIO_FILE);
        let out = backend.generate(&req, &wav, self.progress(job_id, true)).await;
        let _ = self.events.send(Event::Models { state: self.model_state() });
        let out = match out {
            Ok(o) => o,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let song = Song {
            id: id.clone(),
            title: title_from(&req.caption),
            source: SongSource::Generated { request: req.clone(), model: backend.info().id, seed: out.seed, plan: out.plan },
            audio: wav,
            duration_secs: out.duration_secs,
            tracks: Vec::new(),
            created_at: now(),
        };
        self.put_song(song).await?;
        if req.then_split {
            self.submit(JobSpec::Split { song_id: id.clone() }).await?;
        }
        Ok(id)
    }

    async fn run_import(self: &Shared, job_id: &str, req: ImportRequest) -> Result<String> {
        let file_name = req.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let title = req.path.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Imported".into());
        if req.split {
            self.free_vram_for_split().await;
        }
        let id = new_id();
        let dir = paths::songs_dir().join(&id);
        let progress = self.progress(job_id, false);
        let res = if req.split {
            studio_engine::stems::separate(&req.path, &dir, progress).await
        } else {
            studio_engine::stems::convert(&req.path, &dir, progress).await
        };
        let sep = match res {
            Ok(s) => s,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let song = Song {
            id: id.clone(),
            title,
            source: SongSource::Imported { file_name },
            audio: sep.source,
            duration_secs: sep.duration_secs,
            tracks: sep.tracks,
            created_at: now(),
        };
        self.put_song(song).await?;
        Ok(id)
    }

    async fn run_split(self: &Shared, job_id: &str, song_id: &str) -> Result<String> {
        let mut song = self.song(song_id).await.context("the song was deleted")?;
        self.free_vram_for_split().await;
        let dir = paths::songs_dir().join(song_id);
        let sep = studio_engine::stems::separate(&song.audio, &dir, self.progress(job_id, false)).await?;
        song.tracks = sep.tracks;
        self.put_song(song).await?;
        Ok(song_id.to_string())
    }

    /// Encode a song's mix and/or tracks into `req.dest_dir`. CPU only, so it runs at once
    /// (not in the GPU queue), one thread per file.
    pub async fn export(&self, song_id: &str, req: ExportRequest) -> Result<ExportResult> {
        let song = self.song(song_id).await.with_context(|| format!("no such song: {song_id}"))?;
        let ext = req.format.ext();
        let base = req.name.clone().filter(|n| !n.trim().is_empty()).map(|n| slug(&n)).unwrap_or_else(|| slug(&song.title));
        let tracks: Vec<&Track> = song
            .tracks
            .iter()
            .filter(|t| req.tracks.as_ref().is_none_or(|w| w.iter().any(|n| n == &t.name)))
            .collect();
        if let Some(want) = &req.tracks
            && let Some(bad) = want.iter().find(|n| !song.tracks.iter().any(|t| &t.name == *n))
        {
            bail!("the song has no track {bad:?}{}", if song.is_split() { "" } else { " (split it first)" });
        }
        let mut jobs: Vec<(PathBuf, PathBuf, String)> = Vec::new();
        if req.mix {
            let suffix = if tracks.is_empty() { String::new() } else { "-mix".into() };
            jobs.push((song.audio.clone(), req.dest_dir.join(format!("{base}{suffix}.{ext}")), "full mix".into()));
        }
        for t in tracks {
            jobs.push((t.path.clone(), req.dest_dir.join(format!("{base}-{}.{ext}", t.name)), t.name.clone()));
        }
        if jobs.is_empty() {
            bail!("nothing to export: choose the full mix or at least one track");
        }
        std::fs::create_dir_all(&req.dest_dir).with_context(|| format!("create {}", req.dest_dir.display()))?;
        tracing::info!("export {} as {ext}: {} files -> {}", song.id, jobs.len(), req.dest_dir.display());
        let (format, title, started) = (req.format, song.title.clone(), std::time::Instant::now());
        let written = tokio::task::spawn_blocking(move || {
            std::thread::scope(|scope| {
                let handles: Vec<_> = jobs
                    .iter()
                    .map(|(src, dst, part)| {
                        let title = if part == "full mix" { title.clone() } else { format!("{title} ({part})") };
                        scope.spawn(move || {
                            studio_engine::encode::encode(src, dst, format, &studio_engine::encode::Tags { title: &title, comment: "made with studio" })
                                .map(|_| dst.clone())
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().map_err(|_| anyhow::anyhow!("encoder thread panicked"))?).collect::<Result<Vec<_>>>()
            })
        })
        .await??;
        tracing::info!("export {} done in {:.1}s", song.id, started.elapsed().as_secs_f32());
        Ok(ExportResult { written })
    }

    /// The music engine sizes itself to the whole GPU; separation needs ~1.5 GB.
    async fn free_vram_for_split(&self) {
        if self.backends.iter().any(|b| b.is_loaded()) && studio_engine::gpu::free_mib().is_none_or(|f| f < 2500) {
            tracing::info!("not enough free VRAM for separation; unloading the music model");
            self.unload().await;
        }
    }
}

fn title_from(caption: &str) -> String {
    let t: String = caption.trim().chars().take(48).collect();
    if caption.trim().chars().count() > 48 { format!("{}…", t.trim_end()) } else { t }
}

fn load_songs() -> Vec<Song> {
    let mut songs: Vec<Song> = std::fs::read_dir(paths::songs_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| read_json::<Song>(&e.path().join("song.json")))
        .filter(|s| s.audio.is_file())
        .collect();
    songs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    songs
}

fn read_json<T: serde::de::DeserializeOwned>(p: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

fn write_song(song: &Song) -> Result<()> {
    std::fs::write(paths::songs_dir().join(&song.id).join("song.json"), serde_json::to_vec_pretty(song)?)?;
    Ok(())
}

// ---- One-time migration from the first prototype layout (generations/ + projects/) ----

#[derive(serde::Deserialize)]
struct OldGeneration {
    id: String,
    title: String,
    request: GenerateRequest,
    seed: Option<i64>,
    #[serde(default)]
    model: String,
    #[serde(default)]
    plan: serde_json::Value,
    duration_secs: f64,
    created_at: u64,
}

#[derive(serde::Deserialize)]
struct OldProject {
    id: String,
    title: String,
    origin: String,
    tracks: Vec<Track>,
    duration_secs: f64,
    created_at: u64,
}

fn retarget(tracks: Vec<Track>, dir: &Path) -> Vec<Track> {
    tracks
        .into_iter()
        .map(|t| {
            let name = t.path.file_name().map(PathBuf::from).unwrap_or_else(|| format!("{}.wav", t.name).into());
            Track { path: dir.join("stems").join(name), ..t }
        })
        .collect()
}

/// Generations become songs; a project made from a generation becomes that song's tracks (the
/// newest one if it was split twice); a project made from a file becomes an imported song.
/// Leftovers are moved to `legacy/`, nothing is deleted.
fn migrate() -> Result<()> {
    let (gens, projs) = (paths::data_dir().join("generations"), paths::data_dir().join("projects"));
    if !gens.is_dir() && !projs.is_dir() {
        return Ok(());
    }
    let songs = paths::songs_dir();
    let mut moved = 0;
    for e in std::fs::read_dir(&gens).into_iter().flatten().flatten() {
        let Some(g) = read_json::<OldGeneration>(&e.path().join("meta.json")) else { continue };
        let dir = songs.join(&g.id);
        if dir.exists() || !e.path().join(AUDIO_FILE).is_file() {
            continue;
        }
        std::fs::rename(e.path(), &dir)?;
        let _ = std::fs::remove_file(dir.join("meta.json"));
        write_song(&Song {
            id: g.id,
            title: g.title,
            source: SongSource::Generated { request: g.request, model: g.model, seed: g.seed, plan: g.plan },
            audio: dir.join(AUDIO_FILE),
            duration_secs: g.duration_secs,
            tracks: Vec::new(),
            created_at: g.created_at,
        })?;
        moved += 1;
    }
    let mut projects: Vec<(PathBuf, OldProject)> = std::fs::read_dir(&projs)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.path(), read_json::<OldProject>(&e.path().join("project.json"))?)))
        .collect();
    projects.sort_by(|a, b| b.1.created_at.cmp(&a.1.created_at));
    for (path, p) in projects {
        if let Some(gid) = p.origin.strip_prefix("generation:") {
            let dir = songs.join(gid);
            let Some(mut song) = read_json::<Song>(&dir.join("song.json")) else { continue };
            if song.is_split() || dir.join("stems").exists() {
                continue;
            }
            std::fs::rename(path.join("stems"), dir.join("stems"))?;
            song.tracks = retarget(p.tracks, &dir);
            write_song(&song)?;
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let dir = songs.join(&p.id);
            if dir.exists() || !path.join("source.wav").is_file() {
                continue;
            }
            std::fs::rename(&path, &dir)?;
            std::fs::rename(dir.join("source.wav"), dir.join(AUDIO_FILE))?;
            let _ = std::fs::remove_file(dir.join("project.json"));
            write_song(&Song {
                id: p.id,
                title: p.title,
                source: SongSource::Imported { file_name: p.origin },
                audio: dir.join(AUDIO_FILE),
                duration_secs: p.duration_secs,
                tracks: retarget(p.tracks, &dir),
                created_at: p.created_at,
            })?;
        }
        moved += 1;
    }
    let legacy = paths::legacy_dir();
    std::fs::create_dir_all(&legacy)?;
    for d in [gens, projs] {
        if d.is_dir() {
            let to = legacy.join(format!("{}-{}", d.file_name().unwrap().to_string_lossy(), now()));
            std::fs::rename(&d, &to)?;
        }
    }
    tracing::info!("migrated the old library: {moved} items into songs/; the rest is in {}", legacy.display());
    Ok(())
}
