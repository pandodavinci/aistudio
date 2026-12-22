//! Jobs, the one-at-a-time GPU queue, and the on-disk song library (`songs/<id>/`).

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use studio_core::*;
use studio_engine::{CancellationToken, Cancelled, MusicBackend};
use studio_engine::backend::Retake;
use studio_engine::encode::{Part, Source};
use studio_engine::stems::AUDIO_FILE;
use tokio::sync::{RwLock, broadcast, mpsc};

/// The whole song, in its folder.
const SONG_FILE: &str = "audio.flac";

pub struct AppState {
    pub backends: Vec<Arc<dyn MusicBackend>>,
    /// Newest first. A sync lock (held for an instant) so progress callbacks update jobs directly:
    /// in order, and never after the job has finished.
    pub jobs: std::sync::RwLock<Vec<Job>>,
    /// Newest first.
    pub songs: RwLock<Vec<Song>>,
    pub events: broadcast::Sender<Event>,
    queue: mpsc::UnboundedSender<String>,
    /// Who may use the GPU: held by the worker for a whole job, and by an unload.
    gpu: tokio::sync::Mutex<()>,
    /// The audio files of the songs: held to write while some are replaced (a MIDI track is changed and
    /// rendered, old songs are compressed, a song is deleted), and to read while they are exported or cut.
    /// Taken before `songs`.
    pub(crate) files: RwLock<()>,
    /// What the app shows, and since when.
    view: Mutex<Option<(View, std::time::Instant)>>,
    /// Open apps (event sockets that say so).
    pub apps: std::sync::atomic::AtomicUsize,
    /// What agents changed: to undo, and what was undone.
    history: Mutex<(Vec<Change>, Vec<Change>)>,
    /// The job the worker is running, and the token that cancels it.
    running: Mutex<Option<(String, CancellationToken)>>,
    /// When the last job finished (or the server started): drives the idle unload.
    last_activity: Mutex<std::time::Instant>,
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

/// No song or job has this id (HTTP 404).
#[derive(Debug)]
pub struct NotFound(pub String);

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotFound {}

fn no_such_song(id: &str) -> NotFound {
    NotFound(format!("no such song: {id}"))
}

impl AppState {
    pub fn new() -> Result<(Shared, mpsc::UnboundedReceiver<String>)> {
        Self::with_backends(studio_engine::catalog())
    }

    pub fn with_backends(backends: Vec<Arc<dyn MusicBackend>>) -> Result<(Shared, mpsc::UnboundedReceiver<String>)> {
        for dir in [paths::songs_dir(), paths::logs_dir()] {
            std::fs::create_dir_all(dir)?;
        }
        if let Err(e) = migrate(&paths::data_dir()) {
            tracing::warn!("migrating the old library failed: {e:#}");
        }
        let songs = load_songs(&paths::songs_dir());
        tracing::info!("{} songs ({} split)", songs.len(), songs.iter().filter(|s| s.is_split()).count());
        let (queue, rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(1024);
        let state = Arc::new(Self {
            backends,
            jobs: Default::default(),
            songs: RwLock::new(songs),
            events,
            queue,
            gpu: Default::default(),
            files: Default::default(),
            view: Default::default(),
            apps: Default::default(),
            history: Default::default(),
            running: Default::default(),
            last_activity: Mutex::new(std::time::Instant::now()),
        });
        Ok((state, rx))
    }

    pub fn models(&self) -> Vec<ModelInfo> {
        self.backends.iter().map(|b| b.info()).collect()
    }

    pub fn model_state(&self) -> ModelState {
        let any = |state| self.backends.iter().any(|b| b.state() == state);
        if any(ModelState::Ready) {
            ModelState::Ready
        } else if any(ModelState::Loading) {
            ModelState::Loading
        } else {
            ModelState::Unloaded
        }
    }

    fn send_model_state(&self) {
        let _ = self.events.send(Event::Models { state: self.model_state() });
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

    /// A queued or running job that works on the files of this song, if any.
    fn pending_job(&self, song_id: &str) -> Option<Job> {
        let uses = |spec: &JobSpec| match spec {
            JobSpec::Split { song_id: s } | JobSpec::Transcribe { song_id: s, .. } | JobSpec::Retake { song_id: s, .. } => s == song_id,
            JobSpec::Generate(_) | JobSpec::Import(_) => false,
        };
        self.jobs.read().unwrap().iter().find(|j| j.is_pending() && uses(&j.spec)).cloned()
    }

    fn is_queued(&self) -> bool {
        self.jobs.read().unwrap().iter().any(|j| j.status == JobStatus::Queued)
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
            JobSpec::Retake { song_id: id, from_secs, .. } => {
                let song = self.song(id).await.ok_or_else(|| no_such_song(id))?;
                if !song.can_retake {
                    bail!("this song cannot be retaken: only songs generated by this version of the app can");
                }
                if !(0.0..song.duration_secs).contains(from_secs) {
                    bail!("from_secs must be between 0 and {:.1}", song.duration_secs);
                }
            }
            JobSpec::Transcribe { song_id: id, track } => {
                let song = self.song(id).await.ok_or_else(|| no_such_song(id))?;
                stem(&song, track)?;
                song_id = Some(id.clone());
            }
            JobSpec::Split { song_id: id } => {
                let song = self.song(id).await.ok_or_else(|| no_such_song(id))?;
                if song.is_split() {
                    return Err(Conflict(format!("{} is already split into tracks", song.title)).into());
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
            split_job_id: None,
            created_at: now(),
        };
        {
            let mut jobs = self.jobs.write().unwrap();
            // Under the same lock as the insert: of two requests at once, one is refused.
            if let JobSpec::Split { song_id: id } = &job.spec
                && let Some(j) = jobs.iter().find(|j| j.is_pending() && matches!(&j.spec, JobSpec::Split { song_id } if song_id == id))
            {
                return Err(Conflict(format!("already splitting this song (job {})", j.id)).into());
            }
            jobs.insert(0, job.clone());
            let _ = self.events.send(Event::Job(job.clone()));
        }
        tracing::info!("job {} queued: {}", job.id, serde_json::to_string(&job.spec).unwrap_or_default().chars().take(300).collect::<String>());
        let _ = self.queue.send(job.id.clone());
        Ok(job)
    }

    pub fn job(&self, id: &str) -> Option<Job> {
        self.jobs.read().unwrap().iter().find(|j| j.id == id).cloned()
    }

    /// Change a job and tell the clients, atomically, so they see the changes in order.
    fn update(&self, id: &str, f: impl FnOnce(&mut Job)) -> Option<Job> {
        let mut jobs = self.jobs.write().unwrap();
        let job = jobs.iter_mut().find(|j| j.id == id)?;
        f(job);
        let _ = self.events.send(Event::Job(job.clone()));
        Some(job.clone())
    }

    /// Cancel a queued job at once, or ask the running one to stop (it is `Cancelled` when it has).
    pub fn cancel(&self, id: &str) -> Result<Job> {
        let job = self
            .update(id, |j| {
                if j.status == JobStatus::Queued {
                    j.status = JobStatus::Cancelled;
                    j.stage = "cancelled".into();
                }
            })
            .ok_or_else(|| NotFound(format!("no such job: {id}")))?;
        if let Some((running, token)) = &*self.running.lock().unwrap()
            && running == id
        {
            token.cancel();
        }
        Ok(job)
    }

    /// Free the GPU, unless a job is using it. A job queued meanwhile waits and then reloads.
    pub async fn unload(&self) -> Result<(), Conflict> {
        let Ok(_gpu) = self.gpu.try_lock() else {
            return Err(Conflict("the GPU is busy: wait for the running job or cancel it first".into()));
        };
        self.unload_models().await;
        Ok(())
    }

    /// The caller holds `gpu`.
    async fn unload_models(&self) {
        for b in &self.backends {
            b.unload().await;
        }
        self.send_model_state();
    }

    /// Server stop: cancel every job, then free the GPU.
    pub async fn shutdown(&self) {
        let active: Vec<String> = self
            .jobs
            .read()
            .unwrap()
            .iter()
            .filter(|j| j.is_pending())
            .map(|j| j.id.clone())
            .collect();
        for id in active {
            let _ = self.cancel(&id);
        }
        // A cancelled job stops within seconds; if it does not, unloading kills its engine.
        let _gpu = tokio::time::timeout(std::time::Duration::from_secs(10), self.gpu.lock()).await;
        self.unload_models().await;
    }

    /// Free the GPU when the music model has sat unused for `after` (no job running or queued).
    /// Matters most with no GUI (MCP only): nobody presses Unload, and the model holds ~12 GB.
    pub async fn idle_unloader(self: Shared, after: std::time::Duration) {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(15));
        loop {
            tick.tick().await;
            // The GPU first: with it in hand no job can start, or have just ended, between look and unload.
            let Ok(_gpu) = self.gpu.try_lock() else { continue };
            let idle = self.last_activity.lock().unwrap().elapsed();
            if idle >= after && !self.is_queued() && self.backends.iter().any(|b| b.is_loaded()) {
                self.unload_models().await;
                tracing::info!("music model was idle for {} min: unloaded to free the GPU", idle.as_secs() / 60);
            }
        }
    }

    /// Add a MIDI track (`track` None) or change one, by id or name, and play it into its WAV.
    pub async fn write_midi(&self, song_id: &str, track: Option<&str>, edit: MidiEdit, mix: Option<TrackMix>) -> Result<(Song, String)> {
        // One at a time: rendering happens outside the library lock.
        let _files = self.files.write().await;
        let song = self.song(song_id).await.ok_or_else(|| no_such_song(song_id))?;
        let mut new = match track {
            Some(t) => song.midi[midi_index(&song, t)?].clone(),
            None => {
                if edit.name.is_none() || edit.notes.is_none() {
                    bail!("a new MIDI track needs a name and notes");
                }
                // The built-in sounds unless a program is asked for: the same on every machine.
                let (synth, kit) = if edit.program.is_some() { (None, None) } else { (Patch::preset("keys"), Some(DrumKit::default())) };
                MidiTrack { id: new_id(), name: String::new(), program: 0, drums: false, synth, kit, notes: vec![], path: PathBuf::new(), mix: Default::default() }
            }
        };
        let mut taken: Vec<String> = song.layers().into_iter().map(|l| l.name).filter(|n| *n != new.name).collect();
        taken.extend(STEMS.map(String::from)); // it may be split later
        taken.extend([AUDIO_LAYER, MASTER].map(String::from));
        apply_midi_edit(&mut new, edit, &taken)?;
        if let Some(mix) = mix {
            new.mix = mix;
        }
        let id = new.id.clone();
        Ok((self.play_and_store(&song, new, track.is_some()).await?, id))
    }

    /// Play a MIDI track into a new WAV and put it in the song, in place of the one with its id.
    /// The caller holds `files`.
    async fn play_and_store(&self, song: &Song, mut new: MidiTrack, must_exist: bool) -> Result<Song> {
        let song_id = song.id.as_str();
        let old = std::mem::replace(&mut new.path, paths::songs_dir().join(song_id).join("midi").join(format!("{}.flac", new_id())));
        std::fs::create_dir_all(new.path.parent().unwrap())?;
        let (to_play, grid, secs) = (new.clone(), song.grid(), song.duration_secs);
        let played = tokio::task::spawn_blocking(move || studio_engine::synth::render(&to_play, &grid, secs, &to_play.path)).await?;
        let path = new.path.clone();
        let saved = match played {
            Err(e) => Err(e),
            Ok(()) => {
                self.change_song(song_id, |s| {
                    // If the grid moved meanwhile, the notes keep their time.
                    let now = s.grid();
                    for n in new.notes.iter_mut().filter(|_| now != grid) {
                        n.start = now.at(grid.secs(n.start));
                        n.duration *= now.bpm / grid.bpm;
                    }
                    match s.midi.iter_mut().find(|m| m.id == new.id) {
                        Some(m) => {
                            let (was, is) = (m.name.clone(), new.name.clone());
                            *m = MidiTrack { mix: m.mix, ..new };
                            s.automation.iter_mut().filter(|a| a.track == was).for_each(|a| a.track = is.clone());
                        }
                        None if must_exist => bail!("the MIDI track was deleted"),
                        None => s.midi.push(new),
                    }
                    Ok(())
                })
                .await
            }
        };
        let _ = std::fs::remove_file(if saved.is_ok() { old } else { path });
        saved
    }

    pub async fn delete_midi(&self, song_id: &str, track: &str) -> Result<Song> {
        let _files = self.files.write().await;
        self.remove_midi(song_id, track).await
    }

    /// The caller holds `files`.
    async fn remove_midi(&self, song_id: &str, track: &str) -> Result<Song> {
        let mut path = PathBuf::new();
        let song = self
            .change_song(song_id, |s| {
                let gone = s.midi.remove(midi_index(s, track)?);
                path = gone.path;
                s.automation.retain(|a| a.track != gone.name);
                Ok(())
            })
            .await?;
        let _ = std::fs::remove_file(path);
        Ok(song)
    }

    // ---- The app, seen and steered by agents ----

    pub fn set_view(&self, view: Option<View>) {
        *self.view.lock().unwrap() = view.map(|v| (v, std::time::Instant::now()));
    }

    /// Returns when an app was open and none has been for a few seconds (it may be reconnecting).
    pub async fn last_app_closed(&self) {
        let (mut seen, mut gone) = (false, 0);
        while !seen || gone < 5 {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let open = self.apps.load(std::sync::atomic::Ordering::SeqCst) > 0;
            seen |= open;
            gone = if open { 0 } else { gone + 1 };
        }
    }

    /// What the app shows now (the position moves on while it plays). None: no app is open.
    pub fn view(&self) -> Option<View> {
        let (mut v, since) = self.view.lock().unwrap().clone()?;
        if v.playing {
            v.position += since.elapsed().as_secs_f64();
            if let Some((from, to)) = v.loop_range.filter(|(a, b)| b > a && v.position > *b) {
                v.position = from + (v.position - from) % (to - from);
            }
        }
        Some(v)
    }

    /// Send commands to the app, opening it if needed, and wait until its view shows the result.
    pub async fn steer(&self, commands: Vec<AppCommand>, done: impl Fn(&View) -> bool) -> Result<View> {
        if self.view().is_none() {
            open_app()?;
            self.until(std::time::Duration::from_secs(15), |v| v.is_some()).await.context("the app did not open within 15 s")?;
        }
        // The answer must be what the app shows after following, not what it happened to show before.
        let asked = std::time::Instant::now();
        for c in commands {
            tracing::info!("agent steers the app: {c:?}");
            let _ = self.events.send(Event::App(c));
        }
        // A song of several minutes takes a moment to load.
        self.until(std::time::Duration::from_secs(12), |v| v.is_some_and(&done) && self.view.lock().unwrap().as_ref().is_some_and(|(_, at)| *at >= asked)).await.context("the app did not follow within 12 s")
    }

    async fn until(&self, limit: std::time::Duration, ok: impl Fn(Option<&View>) -> bool) -> Option<View> {
        let end = std::time::Instant::now() + limit;
        while std::time::Instant::now() < end {
            let v = self.view();
            if ok(v.as_ref()) {
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        None
    }

    /// Remember what an agent changed (`before` → the song now), so that it can be undone, and tell
    /// the app. Nothing changed: nothing happens.
    pub fn agent_changed(&self, before: &Song, after: &Song, what: &str) {
        let Some(back) = Change::between(after, before, what) else { return };
        let mut history = self.history.lock().unwrap();
        history.0.push(back);
        if history.0.len() > 100 {
            history.0.remove(0);
        }
        history.1.clear();
        let _ = self.events.send(Event::Agent(AgentChange { song_id: after.id.clone(), what: what.into(), undone: false }));
    }

    /// Take back an agent's last change (of this song), or make it again. What else happened since
    /// stays. Returns what it was.
    pub async fn undo(&self, song_id: Option<&str>, redo: bool) -> Result<AgentChange> {
        let change = {
            let mut history = self.history.lock().unwrap();
            let from = if redo { &mut history.1 } else { &mut history.0 };
            let i = from.iter().rposition(|c| song_id.is_none_or(|id| c.song_id == id));
            from.remove(i.context(if redo { "nothing to redo" } else { "nothing to undo" })?)
        };
        let before = self.song(&change.song_id).await.ok_or_else(|| no_such_song(&change.song_id))?;
        {
            let _files = self.files.write().await;
            for m in &change.midi {
                match m {
                    (id, None) => {
                        if before.midi.iter().any(|m| &m.id == id) {
                            self.remove_midi(&change.song_id, id).await?;
                        }
                    }
                    (_, Some(track)) => {
                        let song = self.song(&change.song_id).await.ok_or_else(|| no_such_song(&change.song_id))?;
                        // The old WAV is gone, or is the current one: played again.
                        let path = song.midi.iter().find(|m| m.id == track.id).map(|m| m.path.clone()).unwrap_or_default();
                        self.play_and_store(&song, MidiTrack { path, ..track.clone() }, false).await?;
                    }
                }
            }
        }
        let after = self
            .change_song(&change.song_id, |s| {
                if let Some(t) = &change.title {
                    s.title = t.clone();
                }
                if let Some((beats, by_hand)) = change.beats {
                    move_grid(s, beats);
                    s.beats_by_hand = by_hand;
                }
                for (name, mix) in &change.mix {
                    if let Some(m) = s.mix_mut(name) {
                        *m = *mix;
                    }
                }
                for c in &change.curves {
                    s.set_curve(c.clone());
                }
                if let Some((sections, by_hand)) = &change.sections {
                    (s.sections, s.sections_by_hand) = (sections.clone(), *by_hand);
                }
                if let Some(game) = &change.game {
                    s.game = game.clone();
                }
                Ok(())
            })
            .await?;
        let told = AgentChange { song_id: change.song_id.clone(), what: change.what.clone(), undone: !redo };
        if let Some(back) = Change::between(&after, &before, &change.what) {
            let mut history = self.history.lock().unwrap();
            if redo { history.0.push(back) } else { history.1.push(back) }
        }
        let _ = self.events.send(Event::Agent(told.clone()));
        Ok(told)
    }

    /// Guess the sections of a song, unless someone has set them.
    async fn find_sections(&self, id: &str) {
        let Some(song) = self.song(id).await.filter(|s| !s.sections_by_hand && s.beats.is_some()) else { return };
        let found = tokio::task::spawn_blocking(move || -> Result<Vec<Section>> {
            let audio = studio_engine::listen::load(&song.audio)?;
            let voice = song.tracks.iter().find(|t| t.name == "vocals").map(|t| studio_engine::listen::load(&t.path)).transpose()?;
            Ok(studio_engine::structure::find(&audio, voice.as_ref(), &studio_engine::listen::bar_times(&song.grid(), song.duration_secs)))
        });
        match found.await {
            Ok(Ok(sections)) => {
                let _ = self
                    .change_song(id, |s| {
                        if !s.sections_by_hand {
                            s.sections = sections;
                        }
                        Ok(())
                    })
                    .await;
            }
            Ok(Err(e)) => tracing::warn!("sections of {id}: {e:#}"),
            Err(_) => {}
        }
    }

    /// A new song from bars of this one, in a new order. Every track, note and curve moves along.
    pub async fn arrange(&self, id: &str, req: ArrangeRequest) -> Result<Song> {
        // No file may be replaced while it is being cut.
        let _files = self.files.read().await;
        let song = self.song(id).await.ok_or_else(|| no_such_song(id))?;
        let grid = song.beats.context("this song has no beat grid to cut it by: set its tempo first")?;
        let bars = studio_engine::listen::bar_times(&grid, song.duration_secs).len() as i64;
        if req.parts.is_empty() || req.parts.len() > 200 || req.parts.iter().any(|p| p.bar < 0 || p.bars < 1 || p.bar + p.bars > bars) {
            bail!("each part must be bars of the song (it has {bars}), and there must be at least one");
        }
        if req.parts.iter().map(|p| p.bars).sum::<i64>() > 1000 {
            bail!("too long: at most 1000 bars");
        }
        let per_bar = grid.per_bar as f64;
        let frame = |secs: f64| (secs * SAMPLE_RATE as f64).round() as usize;
        // What comes before the first bar line stays in front if the song still begins there.
        let lead = if req.parts[0].bar == 0 { grid.first } else { 0.0 };
        let mut cuts: Vec<(usize, usize)> = req.parts.iter().map(|p| (frame(grid.secs(p.bar as f64 * per_bar)), frame(grid.secs((p.bar + p.bars) as f64 * per_bar)))).collect();
        cuts[0].0 -= frame(grid.first) - frame(grid.first - lead);
        // The end rings out if the song still ends there.
        let all = frame(song.duration_secs);
        let last = cuts.last_mut().unwrap();
        last.1 = if req.parts.last().is_some_and(|p| p.bar + p.bars == bars) { all } else { last.1.min(all) };
        let secs = cuts.iter().map(|(a, b)| b - a).sum::<usize>() as f64 / SAMPLE_RATE as f64;
        let beats = Beats { first: lead, ..grid };

        // (first beat there, first beat here, beats) of each part.
        let mut here = 0.0;
        let moves: Vec<(f64, f64, f64)> = req
            .parts
            .iter()
            .map(|p| {
                let m = (p.bar as f64 * per_bar, here, p.bars as f64 * per_bar);
                here += m.2;
                m
            })
            .collect();
        let new_id = new_id();
        let dir = paths::songs_dir().join(&new_id);
        std::fs::create_dir_all(dir.join("stems"))?;
        std::fs::create_dir_all(dir.join("midi"))?;
        let mut new = Song {
            id: new_id.clone(),
            title: req.title.filter(|t| !t.trim().is_empty()).unwrap_or(format!("{} (arranged)", song.title)),
            audio: dir.join(SONG_FILE),
            duration_secs: secs,
            beats: Some(beats),
            beats_measured: true,
            can_retake: false,
            sections_by_hand: true,
            created_at: now(),
            ..song.clone()
        };
        // With the audio before the first bar line come its notes and the curves.
        let pickup = req.parts[0].bar == 0;
        for m in &mut new.midi {
            let old = std::mem::take(&mut m.notes);
            for (i, (there, here, len)) in moves.iter().enumerate() {
                let from = if i == 0 && pickup { f64::NEG_INFINITY } else { *there };
                let part = old.iter().filter(|n| (from..there + len).contains(&(n.start + 1e-6)));
                m.notes.extend(part.map(|n| Note { start: n.start - there + here, duration: n.duration.min(there + len - n.start).max(0.01), ..*n }));
            }
            m.id = self::new_id();
            m.path = dir.join("midi").join(format!("{}.flac", self::new_id()));
        }
        for t in &mut new.tracks {
            t.path = dir.join("stems").join(format!("{}.flac", t.name));
        }
        for a in &mut new.automation {
            let old = std::mem::take(&mut a.points);
            a.points.extend(old.iter().filter(|p| pickup && p.0 < 0.0));
            for (there, here, len) in &moves {
                // Its value at both ends of the part, and the points between.
                a.points.push((*here, curve_at(&old, *there, &a.param)));
                a.points.extend(old.iter().filter(|p| p.0 > *there && p.0 < there + len).map(|p| (p.0 - there + here, p.1)));
                a.points.push((here + len, curve_at(&old, there + len, &a.param)));
            }
        }
        let mut sections = req.parts.clone();
        let mut bar = 0;
        for s in &mut sections {
            s.bar = bar;
            bar += s.bars;
        }
        Section::number(&mut sections);
        new.sections = sections;

        let (from, to) = (song, new.clone());
        let work = tokio::task::spawn_blocking(move || -> Result<()> {
            let files: Vec<(PathBuf, PathBuf)> = std::iter::once((from.audio.clone(), to.audio.clone()))
                .chain(from.tracks.iter().zip(&to.tracks).map(|(a, b)| (a.path.clone(), b.path.clone())))
                .collect();
            std::thread::scope(|scope| {
                let cutting: Vec<_> = files.iter().map(|(a, b)| scope.spawn(|| studio_engine::arrange::cut(a, b, &cuts))).collect();
                cutting.into_iter().try_for_each(|t| t.join().map_err(|_| anyhow::anyhow!("cutting failed"))?)
            })?;
            to.midi.iter().try_for_each(|m| studio_engine::synth::render(m, &beats, secs, &m.path))
        });
        if let Err(e) = work.await? {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        self.put_song(new.clone()).await?;
        Ok(new)
    }

    /// Add a sample for the drum machine. Returns the name it got.
    pub async fn add_sample(&self, new: NewSample) -> Result<String> {
        let name = match (&new.path, &new.song_id) {
            (Some(path), _) => {
                if !path.is_file() {
                    bail!("no such file: {}", path.display());
                }
                let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                studio_engine::samples::add_file(path, if new.name.trim().is_empty() { &stem } else { &new.name }).await?
            }
            (None, Some(id)) => {
                let _files = self.files.read().await;
                let song = self.song(id).await.ok_or_else(|| no_such_song(id))?;
                let track = match &new.track {
                    Some(t) => song.layers().into_iter().find(|l| l.name == *t).with_context(|| format!("no track {t:?}"))?.path,
                    None => song.audio.clone(),
                };
                let [from, to] = new.range.context("which part? give a range in seconds")?;
                let name = if new.name.trim().is_empty() { new.track.unwrap_or("sample".into()) } else { new.name };
                tokio::task::spawn_blocking(move || studio_engine::samples::add_cut(&track, from, to, &name)).await??
            }
            _ => bail!("a sample needs a file, or a song and a range"),
        };
        tracing::info!("sample added: {name}");
        let _ = self.events.send(Event::Samples { names: studio_synth::samples::list() });
        Ok(name)
    }

    /// One looping file per level of intensity, a description for programs and one for people.
    pub async fn export_game(&self, id: &str, req: GameExport) -> Result<ExportResult> {
        if req.format == ExportFormat::Mp3 {
            bail!("game layers can't be MP3, which adds silence to every file: use ogg, wav or flac");
        }
        let _files = self.files.read().await;
        let song = self.song(id).await.ok_or_else(|| no_such_song(id))?;
        let (game, grid) = (song.game_mix(), song.grid());
        let base = req.name.as_deref().filter(|n| !n.trim().is_empty()).map_or_else(|| slug(&song.title), slug);
        std::fs::create_dir_all(&req.dest_dir).with_context(|| format!("create {}", req.dest_dir.display()))?;
        // What there is of it: the files, and what is said about them.
        let [from, to] = req.range.map(|s| s.clamp(0.0, song.duration_secs));
        let secs = to - from;
        let mut layers = vec![];
        for (i, name) in game.names.iter().enumerate() {
            let tracks: Vec<Layer> = song.layers().into_iter().filter(|l| game.levels.get(&l.name) == Some(&(i as u8 + 1))).collect();
            if !tracks.is_empty() {
                layers.push((name.clone(), format!("{base}_{}-{}.{}", i + 1, slug(name), req.format.ext()), tracks));
            }
        }
        if layers.is_empty() {
            bail!("no track is in any layer");
        }
        let (dir, format, title, automation) = (req.dest_dir.clone(), req.format, song.title.clone(), song.automation.clone());
        let work: Vec<(PathBuf, String, Vec<Source>)> = layers
            .iter()
            .map(|(name, file, tracks)| {
                let source = |l: &Layer| {
                    let curves = automation.iter().filter(|a| a.track == l.name).cloned().collect();
                    Source { path: l.path.clone(), mix: TrackMix { mute: false, solo: false, ..l.mix }, heard: true, curves }
                };
                (dir.join(file), name.clone(), tracks.iter().map(source).collect())
            })
            .collect();
        let peaks = tokio::task::spawn_blocking(move || {
            work.iter().map(|(path, name, sources)| {
                let tags = studio_engine::encode::Tags { title: &format!("{title} ({name})"), comment: "made with studio" };
                studio_engine::encode::encode_mix(sources, None, &grid, path, format, &tags, Part::Loop([from, to]))
            }).collect::<Result<Vec<f32>>>()
        })
        .await??;
        let files: Vec<serde_json::Value> = layers
            .iter()
            .map(|(name, file, tracks)| serde_json::json!({"name": name, "file": file, "tracks": tracks.iter().map(|t| &t.name).collect::<Vec<_>>()}))
            .collect();
        let samples = ((to * SAMPLE_RATE as f64).round() - (from * SAMPLE_RATE as f64).round()) as u64;
        let info = serde_json::json!({
            "title": song.title, "bpm": grid.bpm, "beats_per_bar": grid.per_bar, "sample_rate": SAMPLE_RATE,
            "loop_samples": samples, "loop_seconds": secs, "bars": (secs * grid.bpm / 60.0 / grid.per_bar as f64 * 100.0).round() / 100.0,
            "layers": files,
        });
        let about = game_readme(&song.title, &layers.iter().map(|(n, f, _)| (n.as_str(), f.as_str())).collect::<Vec<_>>(), &grid);
        let mut written: Vec<PathBuf> = layers.iter().map(|(_, f, _)| req.dest_dir.join(f)).collect();
        for (file, text) in [(format!("{base}.json"), serde_json::to_string_pretty(&info)?), (format!("{base}-how-to-use.txt"), about)] {
            std::fs::write(req.dest_dir.join(&file), text)?;
            written.push(req.dest_dir.join(file));
        }
        let silent = layers.iter().zip(&peaks).filter(|(_, p)| **p < 0.002);
        let notes = silent.map(|((name, _, tracks), _)| format!("the layer {name:?} is silent: nothing from {} in this part of the song", tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", "))).collect();
        tracing::info!("game layers of {id}: {} files -> {}", written.len(), req.dest_dir.display());
        Ok(ExportResult { written, notes })
    }

    /// Songs from before 2026-12-22 are WAVs: made into FLACs, a third of the size. A WAV is deleted only
    /// once its FLAC was read back, found to be the same, and written into the song.
    pub async fn compress_library(self: Shared) {
        let songs: Vec<Song> = self.songs.read().await.clone();
        for old in songs {
            // Not while a job reads its audio, nor while anything else reads or replaces its files.
            let _gpu = self.gpu.lock().await;
            let _files = self.files.write().await;
            let Some(song) = self.song(&old.id).await else { continue };
            let files = |s: &Song| std::iter::once(s.audio.clone()).chain(s.tracks.iter().map(|t| t.path.clone())).chain(s.midi.iter().map(|m| m.path.clone())).collect::<Vec<_>>();
            let wavs: Vec<PathBuf> = files(&song).into_iter().filter(|p| p.extension().is_some_and(|e| e == "wav") && p.starts_with(paths::songs_dir())).collect();
            if wavs.is_empty() {
                continue;
            }
            let work = wavs.clone();
            let made = tokio::task::spawn_blocking(move || work.iter().map(|w| studio_synth::file::compress(w)).collect::<Result<Vec<_>, _>>()).await;
            let made = match made {
                Ok(Ok(m)) => m,
                Ok(Err(e)) => {
                    tracing::warn!("{} stays as it is: {e}", song.title);
                    continue;
                }
                Err(_) => continue,
            };
            let new = |p: &mut PathBuf| {
                if let Some(i) = wavs.iter().position(|w| w == p) {
                    *p = made[i].clone();
                }
            };
            let saved = self
                .change_song(&song.id, |s| {
                    new(&mut s.audio);
                    s.tracks.iter_mut().for_each(|t| new(&mut t.path));
                    s.midi.iter_mut().for_each(|m| new(&mut m.path));
                    Ok(())
                })
                .await;
            if saved.is_ok() {
                let size = |p: &PathBuf| std::fs::metadata(p).map_or(0, |m| m.len()) / 1_000_000;
                tracing::info!("{}: {} MB of audio now take {} MB", song.title, wavs.iter().map(size).sum::<u64>(), made.iter().map(size).sum::<u64>());
                for w in &wavs {
                    let _ = std::fs::remove_file(w);
                }
            }
        }
    }

    /// Songs from before beat grids existed get theirs, one after the other.
    pub async fn measure_missing_beats(self: Shared) {
        let missing: Vec<Song> = self.songs.read().await.iter().filter(|s| !s.beats_measured).cloned().collect();
        for song in missing {
            let beats = measure_beats(&song.audio, &song.source).await;
            let done = self.change_song(&song.id, |s| {
                if !s.beats_measured {
                    (s.beats, s.beats_measured) = (beats, true);
                }
                Ok(())
            });
            if let Err(e) = done.await {
                tracing::warn!("beat grid of {}: {e:#}", song.id);
            }
        }
        let unknown: Vec<String> = self.songs.read().await.iter().filter(|s| s.sections.is_empty()).map(|s| s.id.clone()).collect();
        for id in unknown {
            self.find_sections(&id).await;
        }
    }

    /// Save a new song and tell the clients.
    async fn put_song(&self, song: Song) -> Result<()> {
        write_song(&paths::songs_dir().join(&song.id), &song)?;
        self.songs.write().await.insert(0, song.clone());
        tracing::info!("song {} saved: \"{}\" {:.0}s, {} tracks", song.id, song.title, song.duration_secs, song.tracks.len());
        let _ = self.events.send(Event::Song(song));
        Ok(())
    }

    /// Change a song on disk and in memory, and tell the clients. One change at a time, each on top
    /// of the last (a rename during a split must not be lost when the split ends).
    pub(crate) async fn change_song(&self, id: &str, change: impl FnOnce(&mut Song) -> Result<()>) -> Result<Song> {
        let mut songs = self.songs.write().await;
        let slot = songs.iter_mut().find(|s| s.id == id).ok_or_else(|| no_such_song(id))?;
        let mut song = slot.clone();
        change(&mut song)?;
        write_song(&paths::songs_dir().join(id), &song)?;
        *slot = song.clone();
        let _ = self.events.send(Event::Song(song.clone()));
        Ok(song)
    }

    /// Rename and/or remix.
    pub async fn edit_song(&self, id: &str, edit: SongEdit) -> Result<Song> {
        self.change_song(id, |song| {
            if let Some(title) = edit.title {
                let title = title.trim();
                if title.is_empty() {
                    bail!("the title is empty");
                }
                song.title = title.chars().take(200).collect();
            }
            for (name, mix) in edit.mix.into_iter().flatten() {
                *mix_of(song, &name)? = mix.clamped();
            }
            // The grid first: everything else is placed on it.
            if let Some(b) = edit.beats {
                if !(20.0..=400.0).contains(&b.bpm) || !(1..=16).contains(&b.per_bar) || !b.first.is_finite() {
                    bail!("a beat grid needs a bpm of 20-400 and 1-16 beats per bar");
                }
                // The first bar line of the song, wherever the given one is.
                let new = Beats { first: b.first.rem_euclid(b.per_bar as f64 * 60.0 / b.bpm), ..b };
                move_grid(song, Some(new));
                song.beats_measured = true;
                song.beats_by_hand = true;
            }
            for a in edit.automation.into_iter().flatten() {
                let a = checked_curve(song, a)?;
                song.set_curve(a);
            }
            if let Some(mut sections) = edit.sections {
                sections.sort_by_key(|s| s.bar);
                if sections.len() > 200 || sections.iter().any(|s| s.bars < 1 || s.bar < 0 || s.name.trim().is_empty()) {
                    bail!("a section needs a name, a first bar of 0 or later and at least one bar");
                }
                // Without gaps: each lasts until the next.
                for i in 1..sections.len() {
                    sections[i - 1].bars = (sections[i].bar - sections[i - 1].bar).max(1);
                }
                Section::number(&mut sections);
                (song.sections, song.sections_by_hand) = (sections, true);
            }
            if let Some(g) = edit.game {
                if g.names.is_empty() || g.names.len() > 6 || g.levels.values().any(|l| *l as usize > g.names.len()) {
                    bail!("game layers need 1 to 6 names, and levels no higher than that");
                }
                song.game = Some(g);
            }
            tracing::info!("song {} edited: {:?}", song.id, song.title);
            Ok(())
        })
        .await
    }

    /// Change part of one track's mix.
    pub async fn edit_track_mix(&self, id: &str, track: &str, change: impl FnOnce(&mut TrackMix)) -> Result<Song> {
        self.change_song(id, |song| {
            let mix = mix_of(song, track)?;
            change(mix);
            *mix = mix.clamped();
            Ok(())
        })
        .await
    }

    /// Delete a song and its files, for good.
    pub async fn delete_song(&self, id: &str) -> Result<()> {
        let busy = || self.pending_job(id).map(|j| Conflict(format!("a job is working on this song: wait for job {} or cancel it first", j.id)));
        if let Some(c) = busy() {
            return Err(c.into());
        }
        // Not under an export or a track that is being played.
        let _files = self.files.write().await;
        let mut songs = self.songs.write().await;
        let i = songs.iter().position(|s| s.id == id).ok_or_else(|| no_such_song(id))?;
        if let Some(c) = busy() {
            return Err(c.into());
        }
        // Out of the library in one step, so a failure halfway can't leave half a song in it.
        let gone = paths::data_dir().join(format!("deleted-{id}"));
        std::fs::rename(paths::songs_dir().join(id), &gone).context("delete the song's folder")?;
        let song = songs.remove(i);
        let _ = self.events.send(Event::SongDeleted { id: id.into() });
        tracing::info!("song {id} deleted: {:?}", song.title);
        if let Err(e) = std::fs::remove_dir_all(&gone) {
            tracing::warn!("could not remove {}: {e}", gone.display());
        }
        Ok(())
    }

    /// The worker: one GPU job at a time, in order.
    pub async fn run_queue(self: Shared, mut rx: mpsc::UnboundedReceiver<String>) {
        while let Some(id) = rx.recv().await {
            let gpu = self.gpu.lock().await;
            // Before the job shows as running, so a cancel always finds the token.
            let cancel = CancellationToken::new();
            *self.running.lock().unwrap() = Some((id.clone(), cancel.clone()));
            // It may have been cancelled while it was queued.
            let mut start = false;
            let job = self.update(&id, |j| {
                if j.status == JobStatus::Queued {
                    start = true;
                    j.status = JobStatus::Running;
                    j.stage = "starting".into();
                }
            });
            let Some(job) = job.filter(|_| start) else {
                *self.running.lock().unwrap() = None;
                continue;
            };
            tracing::info!("job {id} running");
            let res = match job.spec {
                JobSpec::Generate(req) => self.run_generate(&id, req, &cancel).await,
                JobSpec::Retake { song_id, from_secs, seed } => self.run_retake(&id, &song_id, from_secs, seed, &cancel).await,
                JobSpec::Transcribe { song_id, track } => self.run_transcribe(&id, &song_id, &track, &cancel).await,
                JobSpec::Import(req) => self.run_import(&id, req, &cancel).await,
                JobSpec::Split { song_id } => self.run_split(&id, &song_id, &cancel).await,
            };
            *self.running.lock().unwrap() = None;
            *self.last_activity.lock().unwrap() = std::time::Instant::now();
            // Before the job shows as finished, so a client can unload as soon as it sees that.
            drop(gpu);
            match res {
                Ok(song_id) => {
                    tracing::info!("job {id} done -> song {song_id}");
                    self.update(&id, |j| {
                        j.status = JobStatus::Done;
                        j.stage = "done".into();
                        j.progress = Some(1.0);
                        j.song_id = Some(song_id);
                    });
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    let cancelled = e.is::<Cancelled>();
                    tracing::warn!("job {id} {}: {msg}", if cancelled { "stopped" } else { "failed" });
                    self.update(&id, |j| {
                        j.status = if cancelled { JobStatus::Cancelled } else { JobStatus::Failed };
                        j.stage = if cancelled { "cancelled".into() } else { "failed".into() };
                        j.error = Some(msg);
                    });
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
        Box::new(move |stage: &str, frac: Option<f32>| {
            let pct = frac.map(|f| (f * 100.0) as i32).unwrap_or(-1);
            if last.0 == stage && last.1 == pct {
                return;
            }
            if last.0 != stage {
                tracing::info!("job {id} stage: {stage}");
            }
            // Entering or leaving the load: the model state changed.
            let load_changed = (last.0 == "loading model") != (stage == "loading model");
            last = (stage.to_string(), pct);
            if music && load_changed {
                state.send_model_state();
            }
            state.update(&id, |j| {
                j.stage = stage.to_string();
                j.progress = frac;
            });
        })
    }

    async fn run_generate(self: &Shared, job_id: &str, req: GenerateRequest, cancel: &CancellationToken) -> Result<String> {
        let backend = self.backend(req.model.as_deref())?;
        let id = self.make_song(job_id, &backend, title_from(&req.caption), &req, None, cancel).await?;
        if req.then_split {
            let split = self.submit(JobSpec::Split { song_id: id.clone() }).await?;
            self.update(job_id, |j| j.split_job_id = Some(split.id));
        }
        Ok(id)
    }

    async fn run_retake(self: &Shared, job_id: &str, song_id: &str, from_secs: f64, seed: Option<i64>, cancel: &CancellationToken) -> Result<String> {
        let song = self.song(song_id).await.context("the song was deleted")?;
        let SongSource::Generated { request, model, plan, .. } = song.source else { bail!("an imported song cannot be retaken") };
        let backend = self.backend(Some(&model))?;
        let take = Retake {
            song_id: song_id.to_string(),
            audio: song.audio.clone(),
            song_dir: paths::songs_dir().join(song_id),
            from_secs,
            seed: seed.unwrap_or_else(|| (uuid::Uuid::new_v4().as_u128() as u32 >> 1) as i64),
        };
        let title = self.take_title(&song.title).await;
        self.make_song(job_id, &backend, title, &request, Some((take, plan)), cancel).await
    }

    /// "Song" -> "Song (take 2)", "Song (take 2)" -> "Song (take 3)": the first free number.
    async fn take_title(&self, title: &str) -> String {
        let base = match title.rsplit_once(" (take ") {
            Some((base, n)) if n.strip_suffix(')').is_some_and(|n| n.parse::<u32>().is_ok()) => base,
            _ => title,
        };
        let songs = self.songs.read().await;
        (2..).map(|n| format!("{base} (take {n})")).find(|t| !songs.iter().any(|s| s.title == *t)).unwrap()
    }

    /// Let `backend` make a song from `request`, or from an earlier song's take (and its plan), and
    /// add it to the library.
    async fn make_song(
        self: &Shared,
        job_id: &str,
        backend: &Arc<dyn MusicBackend>,
        title: String,
        request: &GenerateRequest,
        take: Option<(Retake, serde_json::Value)>,
        cancel: &CancellationToken,
    ) -> Result<String> {
        // One model in VRAM at a time.
        for other in &self.backends {
            if other.info().id != backend.info().id && other.is_loaded() {
                other.unload().await;
            }
        }
        let id = new_id();
        let dir = paths::songs_dir().join(&id);
        std::fs::create_dir_all(&dir)?;
        let audio = dir.join(SONG_FILE);
        let progress = self.progress(job_id, true);
        let made = match &take {
            None => backend.generate(request, &audio, progress, cancel).await,
            Some((take, _)) => backend.retake(take, &audio, progress, cancel).await,
        };
        self.send_model_state();
        let made = match made {
            Ok(m) => m,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let can_retake = studio_engine::backend::can_retake(&dir);
        let (seed, plan, retake_of) = match take {
            None => (made.seed, made.plan, None),
            Some((t, plan)) => (Some(t.seed), plan, Some(RetakeOf { song_id: t.song_id, from_secs: t.from_secs })),
        };
        let source = SongSource::Generated { request: request.clone(), model: backend.info().id, seed, plan, retake_of };
        let beats = measure_beats(&audio, &source).await;
        self.put_song(Song {
            id: id.clone(),
            title,
            source,
            audio,
            duration_secs: made.duration_secs,
            tracks: Vec::new(),
            midi: Vec::new(),
            audio_mix: Default::default(),
            master: Default::default(),
            automation: Vec::new(),
            sections: Vec::new(),
            sections_by_hand: false,
            game: None,
            beats,
            beats_measured: true,
            beats_by_hand: false,
            can_retake,
            created_at: now(),
        })
        .await?;
        self.find_sections(&id).await;
        Ok(id)
    }

    async fn run_import(self: &Shared, job_id: &str, req: ImportRequest, cancel: &CancellationToken) -> Result<String> {
        let file_name = req.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let title = req.path.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Imported".into());
        if req.split {
            self.free_vram_for_split().await;
        }
        let id = new_id();
        let dir = paths::songs_dir().join(&id);
        let progress = self.progress(job_id, false);
        let res = if req.split {
            or_cancelled(cancel, studio_engine::stems::separate(&req.path, &dir, progress)).await
        } else {
            or_cancelled(cancel, studio_engine::stems::convert(&req.path, &dir, progress)).await
        };
        let sep = match res {
            Ok(s) => s,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let source = SongSource::Imported { file_name };
        let mut tracks = retarget(sep.tracks, &dir);
        let mut audio = dir.join(AUDIO_FILE);
        let files = std::iter::once(&mut audio).chain(tracks.iter_mut().map(|t| &mut t.path)).collect();
        if let Err(e) = compress(files).await {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        let beats = measure_beats(&audio, &source).await;
        let song = Song {
            id: id.clone(),
            title,
            source,
            audio,
            duration_secs: sep.duration_secs,
            tracks,
            midi: Vec::new(),
            audio_mix: Default::default(),
            master: Default::default(),
            automation: Vec::new(),
            sections: Vec::new(),
            sections_by_hand: false,
            game: None,
            beats,
            beats_measured: true,
            beats_by_hand: false,
            can_retake: false,
            created_at: now(),
        };
        self.put_song(song).await?;
        self.find_sections(&id).await;
        Ok(id)
    }

    async fn run_transcribe(self: &Shared, job_id: &str, song_id: &str, track: &str, cancel: &CancellationToken) -> Result<String> {
        let song = self.song(song_id).await.context("the song was deleted")?;
        let path = stem(&song, track)?.path.clone();
        let drums = track == "drums";
        let heard = if drums {
            self.progress(job_id, false)("listening to the drums", None);
            tokio::task::spawn_blocking(move || studio_engine::drum_hits::find(&path)).await??
        } else {
            or_cancelled(cancel, studio_engine::transcribe::transcribe(&path, track, self.progress(job_id, false))).await?
        };
        if heard.is_empty() {
            bail!("no notes found in {track}");
        }
        // Songs split before the app listened to the snare.
        if drums
            && !song.beats_by_hand
            && let Some(better) = song.beats.and_then(|b| studio_engine::drum_hits::bars(&heard, &b))
        {
            self.change_song(song_id, |s| {
                move_grid(s, Some(better));
                Ok(())
            })
            .await?;
        }
        let song = self.song(song_id).await.context("the song was deleted")?;
        let grid = song.grid();
        let note = |n: studio_engine::transcribe::HeardNote| {
            Note { start: grid.at(n.start), duration: (n.end - n.start) * grid.bpm / 60.0, pitch: n.pitch, velocity: n.velocity }
        };
        let sound = match track { "bass" => "sub bass", "vocals" => "soft lead", "guitar" => "pluck", "piano" => "keys", _ => "strings" };
        let edit = MidiEdit {
            name: Some(format!("{track} notes")),
            drums: Some(drums),
            synth: Patch::preset(sound),
            notes: Some(heard.into_iter().map(note).collect()),
            ..Default::default()
        };
        // Muted: it doubles the stem it came from.
        self.write_midi(song_id, None, edit, Some(TrackMix { mute: true, ..Default::default() })).await?;
        Ok(song_id.to_string())
    }

    /// The song's grid with the bar lines where the snare says, if it says something else.
    async fn bars_by_snare(&self, drums: &Path, song_id: &str) -> Option<Beats> {
        let grid = self.song(song_id).await?.beats?;
        let drums = drums.to_path_buf();
        let hits = tokio::task::spawn_blocking(move || studio_engine::drum_hits::find(&drums)).await.ok()?.ok()?;
        let better = studio_engine::drum_hits::bars(&hits, &grid)?;
        tracing::info!("bar lines moved by the snare: first {:.3} -> {:.3}", grid.first, better.first);
        Some(better)
    }

    async fn run_split(self: &Shared, job_id: &str, song_id: &str, cancel: &CancellationToken) -> Result<String> {
        let song = self.song(song_id).await.context("the song was deleted")?;
        // Its tracks would lose their mix and effects.
        if song.is_split() {
            return Err(Conflict(format!("{} is already split into tracks", song.title)).into());
        }
        self.free_vram_for_split().await;
        let dir = paths::songs_dir().join(song_id);
        // The worker wants a WAV in the song's folder. A copy made for it goes away again, however this
        // ends; the audio of an old song, which is that WAV, must stay.
        let wav = dir.join(AUDIO_FILE);
        let copy = (song.audio != wav).then(|| ForNow(wav.clone()));
        if copy.is_some() {
            let (from, to) = (song.audio.clone(), wav.clone());
            let copied = tokio::task::spawn_blocking(move || studio_synth::file::write(&to, &studio_synth::file::read_stereo(&from)?)).await?;
            copied.map_err(|e| anyhow::anyhow!(e))?;
        }
        let sep = or_cancelled(cancel, studio_engine::stems::separate(&wav, &dir, self.progress(job_id, false))).await?;
        drop(copy);
        let mut tracks = retarget(sep.tracks, &dir);
        compress(tracks.iter_mut().map(|t| &mut t.path).collect()).await?;
        let drums = tracks.iter().find(|t| t.name == "drums").map(|t| t.path.clone()).unwrap_or_default();
        let bars = self.bars_by_snare(&drums, song_id).await;
        self.change_song(song_id, |song| {
            song.tracks = tracks;
            drop_audio_curves(song);
            if let Some(b) = bars.filter(|_| !song.beats_by_hand) {
                move_grid(song, Some(b));
            }
            tracing::info!("song {} split: {} tracks", song.id, song.tracks.len());
            Ok(())
        })
        .await?;
        // Again, now that the voice can be heard alone.
        self.find_sections(song_id).await;
        Ok(song_id.to_string())
    }

    /// Encode a song's mix and/or tracks into `req.dest_dir`. CPU only, so it runs at once
    /// (not in the GPU queue), one thread per file.
    pub async fn export(&self, song_id: &str, req: ExportRequest) -> Result<ExportResult> {
        // Notes that are being played again right now belong in the export, and no file may go while it runs.
        let _files = self.files.read().await;
        let song = self.song(song_id).await.ok_or_else(|| no_such_song(song_id))?;
        let ext = req.format.ext();
        let mut base = req.name.clone().filter(|n| !n.trim().is_empty()).map(|n| slug(&n)).unwrap_or_else(|| slug(&song.title));
        let mut midi_files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        let part = match (req.range, req.daw) {
            (Some(_), true) => bail!("export either a loop or for a DAW"),
            (Some(range), _) => {
                base += "-loop";
                Part::Loop(range)
            }
            (None, false) => Part::Whole,
            (None, true) => {
                let grid = song.beats.context("this song has no beat grid to line up in a DAW: set its tempo first")?;
                // The song's first bar line becomes the start of bar 2 (or of bar 1 if it is at 0).
                let bar_secs = grid.per_bar as f64 * 60.0 / grid.bpm;
                let pad = if grid.first < 0.001 { 0.0 } else { bar_secs - grid.first };
                base += &format!("_{}bpm", (grid.bpm * 100.0).round() / 100.0);
                if let Some((note, scale)) = song.key().and_then(|k| k.split_once(' ')) {
                    base += &format!("_{note}{}", if scale.starts_with("min") { "m" } else { "" });
                }
                let beat_zero = (pad + grid.first) * grid.bpm / 60.0;
                for m in song.midi.iter().filter(|m| req.tracks.as_ref().is_none_or(|w| w.contains(&m.name))) {
                    let path = req.dest_dir.join(format!("{base}-{}.mid", slug(&m.name)));
                    midi_files.push((path, studio_engine::midi_file::write(m, &grid, beat_zero)));
                }
                Part::Delayed(pad)
            }
        };
        let layers = song.layers();
        // Every stem and MIDI track; the whole audio is the mix's business.
        let all: Vec<&Layer> = layers.iter().filter(|l| l.name != AUDIO_LAYER).collect();
        let tracks: Vec<&Layer> = all
            .iter()
            .copied()
            .filter(|t| req.tracks.as_ref().is_none_or(|w| w.iter().any(|n| n == &t.name)))
            .collect();
        if let Some(want) = &req.tracks
            && let Some(bad) = want.iter().find(|n| !all.iter().any(|t| &t.name == *n))
        {
            bail!("the song has no track {bad:?}{}", if song.is_split() { "" } else { " (split it first)" });
        }
        // An unchanged mix is the original, which sounds better than the sum of its parts.
        let mixdown = (song.is_mixed() && !req.original).then(|| {
            let heard = heard(&layers.iter().map(|l| l.mix).collect::<Vec<_>>());
            layers.iter().zip(heard).map(|(l, heard)| Source { path: l.path.clone(), mix: l.mix, heard, curves: song.curves(&l.name) }).collect::<Vec<_>>()
        });
        let mut jobs: Vec<(PathBuf, PathBuf, String)> = Vec::new();
        if req.mix {
            let suffix = if tracks.is_empty() { "" } else { "-mix" };
            jobs.push((song.audio.clone(), req.dest_dir.join(format!("{base}{suffix}.{ext}")), "full mix".into()));
        }
        for t in tracks {
            jobs.push((t.path.clone(), req.dest_dir.join(format!("{base}-{}.{ext}", slug(&t.name))), t.name.clone()));
        }
        if jobs.is_empty() {
            bail!("nothing to export: choose the full mix or at least one track");
        }
        std::fs::create_dir_all(&req.dest_dir).with_context(|| format!("create {}", req.dest_dir.display()))?;
        tracing::info!("export {} as {ext}: {} files -> {}", song.id, jobs.len(), req.dest_dir.display());
        let (grid, original) = (song.grid(), req.original);
        let master = Source { path: PathBuf::new(), mix: song.master, heard: true, curves: song.curves(MASTER) };
        let song_curves = song.automation.clone();
        let (format, title, started) = (req.format, song.title.clone(), std::time::Instant::now());
        let mut written = tokio::task::spawn_blocking(move || {
            let (mixdown, layers, master, song_curves) = (&mixdown, &layers, &master, &song_curves);
            std::thread::scope(|scope| {
                let handles: Vec<_> = jobs
                    .iter()
                    .map(|(src, dst, name)| {
                        let title = if name == "full mix" { title.clone() } else { format!("{title} ({name})") };
                        scope.spawn(move || {
                            let tags = studio_engine::encode::Tags { title: &title, comment: "made with studio" };
                            match &mixdown {
                                Some(sources) if name == "full mix" => studio_engine::encode::encode_mix(sources, Some(master), &grid, dst, format, &tags, part).map(|_| ()),
                                _ => match layers.iter().find(|l| l.name == *name && !original).map(|l| (l, effect_curves(song_curves, name))) {
                                    // A track alone: with its effects, at its own level.
                                    Some((l, curves)) if l.mix.fx.is_heard() || !curves.is_empty() => {
                                        let mix = TrackMix { fx: l.mix.fx, ..Default::default() };
                                        let alone = Source { path: src.clone(), mix, heard: true, curves };
                                        studio_engine::encode::encode_mix(&[alone], None, &grid, dst, format, &tags, part).map(|_| ())
                                    }
                                    _ => studio_engine::encode::encode(src, dst, format, &tags, part),
                                },
                            }
                            .map(|_| dst.clone())
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().map_err(|_| anyhow::anyhow!("encoder thread panicked"))?).collect::<Result<Vec<_>>>()
            })
        })
        .await??;
        for (path, bytes) in midi_files {
            std::fs::write(&path, bytes).with_context(|| format!("write {}", path.display()))?;
            written.push(path);
        }
        tracing::info!("export {} done in {:.1}s", song.id, started.elapsed().as_secs_f32());
        Ok(ExportResult { written, notes: vec![] })
    }

    /// The music engine sizes itself to the whole GPU; separation needs ~1.5 GB. Called by a
    /// running job, which holds `gpu`.
    async fn free_vram_for_split(&self) {
        if self.backends.iter().any(|b| b.is_loaded()) && studio_engine::gpu::free_mib().is_none_or(|f| f < 2500) {
            tracing::info!("not enough free VRAM for separation; unloading the music model");
            self.unload_models().await;
        }
    }
}

async fn measure_beats(audio: &Path, source: &SongSource) -> Option<Beats> {
    let (audio, (hint, per_bar)) = (audio.to_path_buf(), planned_tempo(source));
    let measured = tokio::task::spawn_blocking(move || studio_engine::beats::measure(&audio, hint, per_bar)).await;
    match measured {
        Ok(Ok(beats)) => {
            tracing::info!("beat grid: {beats:?} (planned: {hint:?})");
            beats
        }
        Ok(Err(e)) => {
            tracing::warn!("beat grid: {e:#}");
            None
        }
        Err(_) => None,
    }
}

/// What the model meant to play: BPM and beats per bar.
fn planned_tempo(source: &SongSource) -> (Option<f64>, u32) {
    let SongSource::Generated { plan, .. } = source else { return (None, 4) };
    let number = |k: &str| plan[k].as_f64().or_else(|| plan[k].as_str()?.split('/').next()?.trim().parse().ok());
    (number("bpm").filter(|b| (30.0..=300.0).contains(b)), number("timesignature").map_or(4, |n| (n as u32).clamp(1, 16)))
}

/// What to put back to undo a change of a song: only the parts that changed, so that undoing one
/// leaves everything done since alone.
struct Change {
    song_id: String,
    what: String,
    title: Option<String>,
    /// The grid (None: there was none), and whether it was set by hand.
    beats: Option<(Option<Beats>, bool)>,
    mix: Vec<(String, TrackMix)>,
    /// Without points: there was none.
    curves: Vec<Automation>,
    /// The sections, and whether they were set by hand.
    sections: Option<(Vec<Section>, bool)>,
    game: Option<Option<GameMix>>,
    /// None: the track did not exist.
    midi: Vec<(String, Option<MidiTrack>)>,
}

impl Change {
    /// What leads from `from` back to `to`. None if that is nothing.
    fn between(from: &Song, to: &Song, what: &str) -> Option<Change> {
        let same = |a: &MidiTrack, b: &MidiTrack| {
            a.name == b.name && a.program == b.program && a.drums == b.drums && a.synth == b.synth && a.kit == b.kit && a.notes == b.notes
        };
        let beats = (from.beats != to.beats).then_some((to.beats, to.beats_by_hand));
        let mut midi: Vec<(String, Option<MidiTrack>)> = vec![];
        for m in &to.midi {
            // Moving the grid rewrites every note: that is undone by moving it back.
            if !from.midi.iter().any(|f| f.id == m.id && (beats.is_some() || same(f, m))) {
                midi.push((m.id.clone(), Some(m.clone())));
            }
        }
        for f in from.midi.iter().filter(|f| !to.midi.iter().any(|m| m.id == f.id)) {
            midi.push((f.id.clone(), None));
        }
        let now = from.mixes();
        let mix = to.mixes().into_iter().filter(|(name, mix)| now.iter().any(|(n, m)| n == name && m != mix)).collect();
        // Moving the grid moves the curves with it.
        let mut curves: Vec<Automation> = vec![];
        if beats.is_none() {
            curves.extend(to.automation.iter().filter(|a| !from.automation.contains(a)).cloned());
            let gone = from.automation.iter().filter(|f| !to.automation.iter().any(|t| t.track == f.track && t.param == f.param));
            curves.extend(gone.map(|f| Automation { points: vec![], ..f.clone() }));
        }
        let title = (from.title != to.title).then(|| to.title.clone());
        let sections = (from.sections != to.sections).then(|| (to.sections.clone(), to.sections_by_hand));
        let game = (from.game != to.game).then(|| to.game.clone());
        let c = Change { song_id: to.id.clone(), what: what.into(), title, beats, mix, curves, sections, game, midi };
        (c.sections.is_some() || c.game.is_some() || !c.curves.is_empty() || c.title.is_some() || c.beats.is_some() || !c.mix.is_empty() || !c.midi.is_empty()).then_some(c)
    }
}

/// Start the desktop app next to this server; it connects by itself.
fn open_app() -> Result<()> {
    let name = if cfg!(windows) { "studio-gui.exe" } else { "studio-gui" };
    let path = std::env::current_exe()?.with_file_name(name);
    if !path.is_file() {
        bail!("the Studio app is not open, and {} does not exist: ask the user to start it (scripts/run.sh)", path.display());
    }
    let mut cmd = std::process::Command::new(&path);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().with_context(|| format!("open {}", path.display()))?;
    // Waited for, so that it does not stay behind as a zombie.
    std::thread::spawn(move || child.wait());
    tracing::info!("opened the app: {}", path.display());
    Ok(())
}

/// A file that is only there for now.
struct ForNow(PathBuf);

impl Drop for ForNow {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Turn fresh WAVs into FLACs, all at once; each path is changed to the new file.
async fn compress(files: Vec<&mut PathBuf>) -> Result<()> {
    let wavs: Vec<PathBuf> = files.iter().map(|p| p.to_path_buf()).collect();
    let made = tokio::task::spawn_blocking(move || {
        std::thread::scope(|scope| {
            let work: Vec<_> = wavs.iter().map(|w| scope.spawn(move || studio_synth::file::compress(w).inspect(|_| drop(std::fs::remove_file(w))))).collect();
            work.into_iter().map(|t| t.join().unwrap_or(Err("compressing failed".into()))).collect::<Result<Vec<_>, String>>()
        })
    });
    for (path, new) in files.into_iter().zip(made.await?.map_err(|e| anyhow::anyhow!(e))?) {
        *path = new;
    }
    Ok(())
}

/// Run `work`, or drop it (which kills its worker process) as soon as `cancel` is cancelled.
async fn or_cancelled<T>(cancel: &CancellationToken, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Cancelled.into()),
        res = work => res,
    }
}

/// The curves of a track that shape its sound; its place in the mix (volume, pan) is not part of it.
pub fn effect_curves(all: &[Automation], track: &str) -> Vec<Automation> {
    all.iter().filter(|a| a.track == track && a.param != "volume" && a.param != "pan").cloned().collect()
}

/// The value of a curve at a beat.
fn curve_at(points: &[(f64, f32)], beat: f64, param: &str) -> f32 {
    let i = points.partition_point(|p| p.0 <= beat);
    match (i.checked_sub(1).map(|i| points[i]), points.get(i)) {
        (Some(a), Some(b)) => {
            let t = ((beat - a.0) / (b.0 - a.0).max(1e-9)) as f32;
            let log = Automation::limits(param).is_some_and(|l| l.2);
            if log { a.1 * (b.1 / a.1).powf(t) } else { a.1 + (b.1 - a.1) * t }
        }
        (Some(a), None) => a.1,
        (None, Some(b)) => b.1,
        (None, None) => 0.0,
    }
}

fn game_readme(title: &str, layers: &[(&str, &str)], grid: &Beats) -> String {
    let list: String = layers.iter().map(|(name, file)| format!("  {file}   comes in at \"{name}\"\n")).collect();
    format!(
        "{title}: music that follows the game\n\n{list}\n\
        These files are the same music in layers. They have exactly the same length and loop without a gap.\n\n\
        1. Start ALL of them at the same moment, looping, with only the first one audible (volume 1, the others 0).\n\
        2. When the game gets more intense, fade the next layer in. Keep the ones before it playing.\n\
        3. When it calms down, fade it out again. Never stop or restart a layer: they would lose sync.\n\n\
        A fade of {:.1} s (one bar) sounds natural; starting it on a bar line sounds best.\n\
        Tempo {:.2} BPM, {} beats per bar. The .json file has all of this for your code.\n\n\
        Godot 4:  one AudioStreamPlayer with an AudioStreamSynchronized holding the files (import them with Loop on);\n\
                  set_sync_stream_volume(layer, dB) to fade.\n\
        Unity:    one looping AudioSource per file, all started with PlayScheduled(the same time); fade .volume.\n\
        FMOD / Wwise: one multi-track event (or blend container) driven by an \"intensity\" parameter.\n",
        grid.per_bar as f64 * 60.0 / grid.bpm,
        grid.bpm,
        grid.per_bar,
    )
}

/// Points in order and inside the limits. Err: no such track or parameter.
fn checked_curve(song: &Song, mut a: Automation) -> Result<Automation> {
    if !song.mixes().iter().any(|(n, _)| *n == a.track) {
        bail!("the song has no track {:?}", a.track);
    }
    let Some((min, max, _)) = Automation::limits(&a.param) else {
        bail!("{:?} can't change over time: volume, pan or one of {:?}", a.param, Fx::PARAMS.iter().map(|p| p.key).collect::<Vec<_>>());
    };
    if a.points.len() > 2000 || a.points.iter().any(|(b, v)| !b.is_finite() || !v.is_finite()) {
        bail!("bad curve: at most 2000 points, all of them numbers");
    }
    a.points.iter_mut().for_each(|p| p.1 = p.1.clamp(min, max));
    a.points.sort_by(|x, y| x.0.total_cmp(&y.0));
    Ok(a)
}

fn stem<'a>(song: &'a Song, name: &str) -> Result<&'a Track> {
    let hint = if song.is_split() { "" } else { " (split it first)" };
    song.tracks.iter().find(|t| t.name == name).with_context(|| format!("the song has no track {name:?}{hint}"))
}

fn mix_of<'a>(song: &'a mut Song, name: &str) -> Result<&'a mut TrackMix> {
    let hint = if song.is_split() { "" } else { " (split it first)" };
    song.mix_mut(name).with_context(|| format!("the song has no track {name:?}{hint}"))
}

/// The whole audio of a split song is not a track any more: its curves could not be changed or removed.
fn drop_audio_curves(song: &mut Song) {
    if song.is_split() {
        song.automation.retain(|a| a.track != AUDIO_LAYER);
    }
}

/// A new beat grid, or none; notes keep sounding when they did.
fn move_grid(song: &mut Song, beats: Option<Beats>) {
    let old = song.grid();
    song.beats = beats;
    let new = song.grid();
    for n in song.midi.iter_mut().flat_map(|m| &mut m.notes) {
        n.start = new.at(old.secs(n.start));
        n.duration *= new.bpm / old.bpm;
    }
    for p in song.automation.iter_mut().flat_map(|a| &mut a.points) {
        p.0 = new.at(old.secs(p.0));
    }
}

/// By id or name.
fn midi_index(song: &Song, track: &str) -> Result<usize> {
    let found = song.midi.iter().position(|m| m.id == track || m.name == track);
    found.ok_or_else(|| NotFound(format!("the song has no MIDI track {track:?}")).into())
}

const MAX_NOTES: usize = 20_000;

/// Apply an edit to a track's data (not its sound yet). `taken`: names it can't have.
fn apply_midi_edit(track: &mut MidiTrack, edit: MidiEdit, taken: &[String]) -> Result<()> {
    if let Some(name) = edit.name {
        let name: String = name.trim().chars().take(40).collect();
        let name = if name.is_empty() { "notes".to_string() } else { name };
        let numbered = (2..).map(|n| format!("{name} {n}"));
        track.name = std::iter::once(name.clone()).chain(numbered).find(|n| !taken.contains(n)).unwrap();
    }
    if let Some(p) = edit.program {
        if p > 127 {
            bail!("program must be 0-127 (General MIDI)");
        }
        track.program = p;
        track.synth = None;
        track.kit = None;
    }
    track.drums = edit.drums.unwrap_or(track.drums);
    if let Some(p) = edit.synth {
        track.synth = Some(p.clamped());
    }
    if let Some(k) = edit.kit {
        let kit = k.checked().map_err(|e| anyhow::anyhow!(e))?;
        let there = studio_synth::samples::list();
        if let Some(gone) = kit.samples.values().find(|s| !there.contains(s)) {
            bail!("no sample {gone:?}: there are {there:?}");
        }
        track.kit = Some(kit);
    }
    if let Some(new) = edit.notes {
        for n in &new {
            if !(n.start.is_finite() && n.duration.is_finite() && n.duration > 0.0 && n.pitch < 128 && (1..128).contains(&n.velocity)) {
                bail!("bad note {n:?}: needs a duration above 0, a pitch of 0-127 and a velocity of 1-127");
            }
        }
        match edit.range {
            Some([from, to]) => {
                track.notes.retain(|n| !(from..to).contains(&n.start));
                track.notes.extend(new);
            }
            None => track.notes = new,
        }
    }
    if let Some(by) = edit.transpose {
        for n in &mut track.notes {
            n.pitch = u8::try_from(n.pitch as i32 + by).ok().filter(|p| *p < 128).context("transposed out of the MIDI range")?;
        }
    }
    if track.notes.len() > MAX_NOTES {
        bail!("too many notes ({}, at most {MAX_NOTES})", track.notes.len());
    }
    let round = |x: f64| (x * 1e4).round() / 1e4;
    for n in &mut track.notes {
        (n.start, n.duration) = (round(n.start), round(n.duration).max(1e-4));
    }
    track.notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    Ok(())
}

fn title_from(caption: &str) -> String {
    let t: String = caption.trim().chars().take(48).collect();
    if caption.trim().chars().count() > 48 { format!("{}…", t.trim_end()) } else { t }
}

pub(crate) fn load_songs(songs_dir: &Path) -> Vec<Song> {
    let mut songs: Vec<Song> = std::fs::read_dir(songs_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| read_song(&e.path()))
        .filter(|s| s.audio.is_file())
        .collect();
    songs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    songs
}

fn read_json<T: serde::de::DeserializeOwned>(p: &Path) -> Option<T> {
    let bytes = std::fs::read(p).ok()?;
    serde_json::from_slice(&bytes).inspect_err(|e| tracing::warn!("ignoring {}: {e}", p.display())).ok()
}

/// Read `<dir>/song.json`, with absolute paths.
fn read_song(dir: &Path) -> Option<Song> {
    let mut song: Song = read_json(&dir.join("song.json"))?;
    song.can_retake = studio_engine::backend::can_retake(dir);
    song.audio = resolve(&song.audio, dir, "");
    for t in &mut song.tracks {
        t.path = resolve(&t.path, dir, "stems");
    }
    for m in &mut song.midi {
        m.path = resolve(&m.path, dir, "midi");
    }
    // Songs that were split before `run_split` did this.
    drop_audio_curves(&mut song);
    Some(song)
}

/// Older `song.json` files hold absolute paths, wrong once the library is moved or copied: the
/// file of that name in the song's own folder wins.
fn resolve(stored: &Path, dir: &Path, subdir: &str) -> PathBuf {
    // On Windows "/home/x" has a root but is not "absolute": still not one of ours.
    if stored.is_relative() && !stored.has_root() {
        return dir.join(stored);
    }
    let own = stored.file_name().map(|name| dir.join(subdir).join(name));
    own.filter(|p| p.is_file()).unwrap_or_else(|| stored.to_path_buf())
}

/// Write `<dir>/song.json`, with paths relative to `dir` (and `/` on every OS) so the library can
/// be moved. Through a temp file, so a crash leaves the old version or the new one, never half.
pub(crate) fn write_song(dir: &Path, song: &Song) -> Result<()> {
    let relative = |p: &Path| match p.strip_prefix(dir) {
        Ok(rel) => PathBuf::from(rel.iter().map(|c| c.to_string_lossy()).collect::<Vec<_>>().join("/")),
        Err(_) => p.to_path_buf(),
    };
    let mut stored = song.clone();
    stored.audio = relative(&song.audio);
    for t in &mut stored.tracks {
        t.path = relative(&t.path);
    }
    for m in &mut stored.midi {
        m.path = relative(&m.path);
    }
    let (tmp, dst) = (dir.join("song.json.tmp"), dir.join("song.json"));
    let mut file = std::fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
    std::io::Write::write_all(&mut file, &serde_json::to_vec_pretty(&stored)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, &dst).with_context(|| format!("write {}", dst.display()))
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
pub(crate) fn migrate(data_dir: &Path) -> Result<()> {
    let (gens, projs) = (data_dir.join("generations"), data_dir.join("projects"));
    if !gens.is_dir() && !projs.is_dir() {
        return Ok(());
    }
    let songs = data_dir.join("songs");
    let mut moved = 0;
    for e in std::fs::read_dir(&gens).into_iter().flatten().flatten() {
        let Some(g) = read_json::<OldGeneration>(&e.path().join("meta.json")) else { continue };
        let dir = songs.join(&g.id);
        if dir.exists() || !e.path().join(AUDIO_FILE).is_file() {
            continue;
        }
        std::fs::rename(e.path(), &dir)?;
        let _ = std::fs::remove_file(dir.join("meta.json"));
        write_song(&dir, &Song {
            id: g.id,
            title: g.title,
            source: SongSource::Generated { request: g.request, model: g.model, seed: g.seed, plan: g.plan, retake_of: None },
            audio: dir.join(AUDIO_FILE),
            duration_secs: g.duration_secs,
            tracks: Vec::new(),
            midi: Vec::new(),
            audio_mix: Default::default(),
            master: Default::default(),
            automation: Vec::new(),
            sections: Vec::new(),
            sections_by_hand: false,
            game: None,
            beats: None,
            beats_measured: false,
            beats_by_hand: false,
            can_retake: false,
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
            let Some(mut song) = read_song(&dir) else { continue };
            if song.is_split() || dir.join("stems").exists() {
                continue;
            }
            std::fs::rename(path.join("stems"), dir.join("stems"))?;
            song.tracks = retarget(p.tracks, &dir);
            write_song(&dir, &song)?;
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let dir = songs.join(&p.id);
            if dir.exists() || !path.join("source.wav").is_file() {
                continue;
            }
            std::fs::rename(&path, &dir)?;
            std::fs::rename(dir.join("source.wav"), dir.join(AUDIO_FILE))?;
            let _ = std::fs::remove_file(dir.join("project.json"));
            write_song(&dir, &Song {
                id: p.id,
                title: p.title,
                source: SongSource::Imported { file_name: p.origin },
                audio: dir.join(AUDIO_FILE),
                duration_secs: p.duration_secs,
                tracks: retarget(p.tracks, &dir),
                midi: Vec::new(),
                audio_mix: Default::default(),
            master: Default::default(),
            automation: Vec::new(),
            sections: Vec::new(),
            sections_by_hand: false,
            game: None,
                beats: None,
                beats_measured: false,
            beats_by_hand: false,
                can_retake: false,
                created_at: p.created_at,
            })?;
        }
        moved += 1;
    }
    let legacy = data_dir.join("legacy");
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
