//! Queue, cancel, unload, HTTP and library tests with a fake music model: no GPU, no weights.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use studio_core::*;
use studio_engine::backend::{GeneratedAudio, ProgressFn, Retake};
use studio_engine::{CancellationToken, Cancelled, MusicBackend};
use tower::ServiceExt;

use crate::state::{AppState, Shared, load_songs, migrate, write_song};

/// "Loads", reports progress, then works until `finish` (or a cancel), and writes a short WAV.
#[derive(Default)]
pub(crate) struct Fake {
    loading: AtomicBool,
    loaded: AtomicBool,
    generating: AtomicBool,
    finish: AtomicBool,
    unloaded_while_generating: AtomicBool,
    generated: AtomicUsize,
}

#[async_trait::async_trait]
impl MusicBackend for Fake {
    fn info(&self) -> ModelInfo {
        ModelInfo { id: "fake".into(), name: "Fake".into(), available: true, loaded: self.is_loaded(), note: None }
    }

    fn state(&self) -> ModelState {
        match (self.loaded.load(SeqCst), self.loading.load(SeqCst)) {
            (true, _) => ModelState::Ready,
            (_, true) => ModelState::Loading,
            _ => ModelState::Unloaded,
        }
    }

    async fn generate(&self, req: &GenerateRequest, wav: &Path, mut progress: ProgressFn, cancel: &CancellationToken) -> Result<GeneratedAudio> {
        self.loading.store(true, SeqCst);
        progress("loading model", None);
        tokio::time::sleep(Duration::from_millis(20)).await;
        self.loading.store(false, SeqCst);
        self.loaded.store(true, SeqCst);
        self.generating.store(true, SeqCst);
        for i in 0..100 {
            progress("music", Some(i as f32 / 100.0));
        }
        while !self.finish.load(SeqCst) && !cancel.is_cancelled() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.generating.store(false, SeqCst);
        if cancel.is_cancelled() {
            return Err(Cancelled.into());
        }
        if req.caption == "cancel culture" {
            anyhow::bail!("cannot sing about cancel culture");
        }
        self.generated.fetch_add(1, SeqCst);
        write_wav(wav);
        fake_retake_files(wav);
        Ok(GeneratedAudio { seed: Some(1), plan: serde_json::Value::Null, duration_secs: 0.5 })
    }

    async fn retake(&self, take: &Retake, wav: &Path, _progress: ProgressFn, _cancel: &CancellationToken) -> Result<GeneratedAudio> {
        assert!(take.audio.is_file() && take.audio.starts_with(&take.song_dir));
        write_wav(wav);
        fake_retake_files(wav);
        Ok(GeneratedAudio { seed: None, plan: serde_json::Value::Null, duration_secs: 0.5 })
    }

    async fn unload(&self) {
        if self.generating.load(SeqCst) {
            self.unloaded_while_generating.store(true, SeqCst);
        }
        self.loaded.store(false, SeqCst);
    }
}

fn fake_retake_files(wav: &Path) {
    for f in ["retake.npz", "retake.json"] {
        std::fs::write(wav.with_file_name(f), "{}").unwrap();
    }
}

/// Half a second of a stereo tone, different on each side. FLAC or WAV by the name.
fn write_wav(path: &Path) {
    let samples: Vec<i16> = (0..SAMPLE_RATE / 2)
        .flat_map(|i| {
            let t = i as f32 / SAMPLE_RATE as f32 * std::f32::consts::TAU;
            [((t * 440.0).sin() * 12000.0) as i16, ((t * 330.0).sin() * 9000.0) as i16]
        })
        .collect();
    studio_synth::file::write(path, &samples).unwrap();
}

/// The data folder all tests of this process share (it comes from the environment).
fn data_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        // A fixed name, emptied on each run, so runs don't pile up.
        let dir = std::env::temp_dir().join("studio-server-tests");
        let _ = std::fs::remove_dir_all(&dir);
        unsafe { std::env::set_var("STUDIO_DATA_DIR", &dir) };
        // No test may start the real splitter.
        unsafe { std::env::set_var("STUDIO_UV", dir.join("no-uv")) };
        dir
    })
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("studio-server-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(crate) fn server() -> (Shared, Arc<Fake>) {
    data_dir();
    let fake = Arc::new(Fake::default());
    let (state, queue) = AppState::with_backends(vec![fake.clone()]).unwrap();
    tokio::spawn(state.clone().run_queue(queue));
    (state, fake)
}

fn generate(caption: &str) -> JobSpec {
    JobSpec::Generate(GenerateRequest { caption: caption.into(), ..Default::default() })
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for: {what}");
}

async fn finished(state: &Shared, id: &str) -> Job {
    until("the job to finish", || !matches!(state.job(id).unwrap().status, JobStatus::Queued | JobStatus::Running)).await;
    state.job(id).unwrap()
}

async fn http(state: &Shared, method: &str, path: &str, body: &str) -> (StatusCode, serde_json::Value) {
    let app = crate::api::routes().with_state(state.clone());
    let req = Request::builder().method(method).uri(path).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

#[tokio::test(flavor = "multi_thread")]
async fn events_are_ordered_and_nothing_follows_the_end() {
    let (state, fake) = server();
    let mut events = state.events.subscribe();
    fake.finish.store(true, SeqCst);
    let job = state.submit(generate("a song")).await.unwrap();
    let done = finished(&state, &job.id).await;
    assert_eq!((done.status, done.stage.as_str()), (JobStatus::Done, "done"));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (mut progress, mut models, mut last) = (vec![], vec![], None);
    while let Ok(ev) = events.try_recv() {
        match ev {
            Event::Job(j) => {
                if j.stage == "music" {
                    progress.push(j.progress.unwrap());
                }
                last = Some(j);
            }
            Event::Models { state } => models.push(state),
            _ => {}
        }
    }
    assert!(progress.len() > 90, "{}", progress.len()); // whole percents only, so rounding merges a few
    assert!(progress.is_sorted());
    assert_eq!(last.unwrap().status, JobStatus::Done);
    assert_eq!(models, [ModelState::Loading, ModelState::Ready, ModelState::Ready]);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancels_running_and_queued_jobs() {
    let (state, fake) = server();
    let running = state.submit(generate("one")).await.unwrap();
    let queued = state.submit(generate("two")).await.unwrap();
    until("the first job to run", || fake.generating.load(SeqCst)).await;
    assert_eq!(state.cancel(&queued.id).unwrap().status, JobStatus::Cancelled);
    state.cancel(&running.id).unwrap();
    assert_eq!(finished(&state, &running.id).await.status, JobStatus::Cancelled);

    // The queue goes on, skipping the cancelled job. A failure that mentions "cancel" is a failure.
    fake.finish.store(true, SeqCst);
    let next = state.submit(generate("cancel culture")).await.unwrap();
    assert_eq!(finished(&state, &next.id).await.status, JobStatus::Failed);
    assert_eq!(state.job(&queued.id).unwrap().status, JobStatus::Cancelled);
    assert_eq!(fake.generated.load(SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_is_never_lost_while_the_job_starts() {
    let (state, _fake) = server();
    for _ in 0..50 {
        let job = state.submit(generate("x")).await.unwrap();
        until("the job to start", || state.job(&job.id).unwrap().status == JobStatus::Running).await;
        state.cancel(&job.id).unwrap();
        assert_eq!(finished(&state, &job.id).await.status, JobStatus::Cancelled);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unload_never_hits_a_running_job() {
    let (state, fake) = server();
    let job = state.submit(generate("x")).await.unwrap();
    until("the job to run", || fake.generating.load(SeqCst)).await;
    assert_eq!(http(&state, "POST", "/api/models/unload", "").await.0, StatusCode::CONFLICT);
    fake.finish.store(true, SeqCst);
    assert_eq!(finished(&state, &job.id).await.status, JobStatus::Done);
    assert_eq!(http(&state, "POST", "/api/models/unload", "").await.0, StatusCode::OK);
    assert_eq!(state.model_state(), ModelState::Unloaded);

    // Hammer unload while jobs come and go.
    let unloader = tokio::spawn({
        let state = state.clone();
        async move {
            loop {
                let _ = state.unload().await;
                tokio::task::yield_now().await;
            }
        }
    });
    for _ in 0..20 {
        let job = state.submit(generate("x")).await.unwrap();
        assert_eq!(finished(&state, &job.id).await.status, JobStatus::Done);
    }
    unloader.abort();
    assert!(!fake.unloaded_while_generating.load(SeqCst));
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_cancels_everything_and_unloads() {
    let (state, fake) = server();
    let running = state.submit(generate("one")).await.unwrap();
    let queued = state.submit(generate("two")).await.unwrap();
    until("the job to run", || fake.generating.load(SeqCst)).await;
    state.shutdown().await;
    assert_eq!(finished(&state, &running.id).await.status, JobStatus::Cancelled);
    assert_eq!(state.job(&queued.id).unwrap().status, JobStatus::Cancelled);
    assert!(!fake.is_loaded() && !fake.unloaded_while_generating.load(SeqCst));
}

#[tokio::test(flavor = "multi_thread")]
async fn http_status_codes() {
    let (state, fake) = server();
    let export = r#"{"dest_dir": "/nonexistent"}"#;
    for (path, body) in [("/api/songs/nope/split", ""), ("/api/songs/nope/export", export), ("/api/jobs/nope/cancel", "")] {
        assert_eq!(http(&state, "POST", path, body).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(http(&state, "POST", "/api/generate", r#"{"caption": " "}"#).await.0, StatusCode::BAD_REQUEST);

    // Splitting twice. A long job in front keeps the split queued, so no real splitter starts.
    fake.finish.store(true, SeqCst);
    let first = state.submit(generate("a song")).await.unwrap();
    let song = finished(&state, &first.id).await.song_id.unwrap();
    fake.finish.store(false, SeqCst);
    let blocker = state.submit(generate("blocker")).await.unwrap();
    until("the blocker to run", || fake.generating.load(SeqCst)).await;
    assert_eq!(http(&state, "GET", "/api/models", "").await.1["state"], "ready");
    let split = format!("/api/songs/{song}/split");
    let (code, job) = http(&state, "POST", &split, "").await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(http(&state, "POST", &split, "").await.0, StatusCode::CONFLICT);
    state.cancel(job["id"].as_str().unwrap()).unwrap();
    state.cancel(&blocker.id).unwrap();
    finished(&state, &blocker.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn then_split_names_the_split_job() {
    let (state, fake) = server();
    let spec = JobSpec::Generate(GenerateRequest { caption: "x".into(), then_split: true, ..Default::default() });
    let job = state.submit(spec).await.unwrap();
    until("the job to run", || fake.generating.load(SeqCst)).await;
    // Cancel the split as soon as it appears: this test must not start the real splitter.
    let mut events = state.events.subscribe();
    let canceller = tokio::spawn({
        let state = state.clone();
        async move {
            while let Ok(ev) = events.recv().await {
                if let Event::Job(j) = ev && matches!(j.spec, JobSpec::Split { .. }) {
                    return state.cancel(&j.id).unwrap().id;
                }
            }
            unreachable!()
        }
    });
    fake.finish.store(true, SeqCst);
    let split = canceller.await.unwrap();
    assert_eq!(finished(&state, &job.id).await.split_job_id, Some(split));
}

#[tokio::test(flavor = "multi_thread")]
async fn exports_every_format() {
    let (state, fake) = server();
    fake.finish.store(true, SeqCst);
    let job = state.submit(generate("Dark synthwave!")).await.unwrap();
    let id = finished(&state, &job.id).await.song_id.unwrap();
    let source = samples(&state.song(&id).await.unwrap().audio);
    let dest_dir = temp_dir();
    for format in ExportFormat::ALL {
        let req = ExportRequest { dest_dir: dest_dir.clone(), format, mix: true, original: false, tracks: None, range: None, daw: false, name: None };
        let written = state.export(&id, req).await.unwrap().written;
        assert_eq!(written, [dest_dir.join(format!("dark-synthwave.{}", format.ext()))]);
        // ffmpeg is needed for imports anyway, but don't fail a machine without it.
        let decoded = std::process::Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&written[0]).args(["-f", "s16le", "-"]).output();
        let Ok(decoded) = decoded else { continue };
        assert!(decoded.status.success(), "{}", String::from_utf8_lossy(&decoded.stderr));
        if matches!(format, ExportFormat::Mp3 | ExportFormat::Ogg) {
            assert!(decoded.stdout.len() >= 2 * source.len() - 4 * 128, "ffmpeg skips a little at the start of an Ogg file");
        } else {
            let same = decoded.stdout.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).eq(source.iter().copied());
            assert!(same, "{format:?} is lossless");
        }
    }
    let bad = ExportRequest { dest_dir: dest_dir.clone(), format: ExportFormat::Wav, mix: false, original: false, tracks: Some(vec!["drums".into()]), range: None, daw: false, name: None };
    assert!(state.export(&id, bad).await.unwrap_err().to_string().contains("split it first"));
    std::fs::remove_dir_all(dest_dir).unwrap();
}

/// A split song in `<root>/songs/s1`, not yet saved.
fn split_song(root: &Path) -> (PathBuf, Song) {
    let dir = root.join("songs/s1");
    std::fs::create_dir_all(dir.join("stems")).unwrap();
    write_wav(&dir.join("audio.wav"));
    write_wav(&dir.join("stems/drums.wav"));
    let song = Song {
        id: "s1".into(),
        title: "S".into(),
        source: SongSource::Imported { file_name: "s.flac".into() },
        audio: dir.join("audio.wav"),
        duration_secs: 0.5,
        tracks: vec![Track { name: "drums".into(), path: dir.join("stems/drums.wav"), peak: 0.4, mix: Default::default() }],
        midi: vec![],
        audio_mix: Default::default(),
        master: Default::default(),
        automation: vec![],
        sections: vec![],
        sections_by_hand: false,
        game: None,
        beats: None,
        beats_measured: false,
        beats_by_hand: false,
        can_retake: false,
        created_at: 1,
    };
    (dir, song)
}

#[test]
fn the_library_can_be_moved() {
    let root = temp_dir();
    let (dir, song) = split_song(&root);
    for old_format in [false, true] {
        if old_format {
            // As written before: absolute paths, here to a place that no longer exists.
            let mut old = song.clone();
            old.audio = "/old/place/songs/s1/audio.wav".into();
            old.tracks[0].path = "/old/place/songs/s1/stems/drums.wav".into();
            std::fs::write(dir.join("song.json"), serde_json::to_vec(&old).unwrap()).unwrap();
        } else {
            write_song(&dir, &song).unwrap();
            let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("song.json")).unwrap()).unwrap();
            assert_eq!((&stored["audio"], &stored["tracks"][0]["path"]), (&"audio.wav".into(), &"stems/drums.wav".into()));
            assert!(!dir.join("song.json.tmp").exists());
        }
        let moved = root.with_extension("moved");
        std::fs::rename(&root, &moved).unwrap();
        let songs = load_songs(&moved.join("songs"));
        assert_eq!(songs[0].audio, moved.join("songs/s1/audio.wav"));
        assert_eq!(songs[0].tracks[0].path, moved.join("songs/s1/stems/drums.wav"));
        std::fs::rename(&moved, &root).unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn migrates_the_first_layout() {
    let root = temp_dir();
    let (generation, project) = (root.join("generations/g1"), root.join("projects/p1"));
    std::fs::create_dir_all(&generation).unwrap();
    std::fs::create_dir_all(project.join("stems")).unwrap();
    std::fs::create_dir_all(root.join("songs")).unwrap();
    write_wav(&generation.join("audio.wav"));
    write_wav(&project.join("stems/bass.wav"));
    std::fs::write(generation.join("meta.json"), r#"{"id":"g1","title":"G","request":{"caption":"g"},"seed":3,"duration_secs":0.5,"created_at":1}"#).unwrap();
    std::fs::write(
        project.join("project.json"),
        r#"{"id":"p1","title":"G","origin":"generation:g1","tracks":[{"name":"bass","path":"/old/p1/stems/bass.wav","peak":0.5}],"duration_secs":0.5,"created_at":2}"#,
    )
    .unwrap();
    migrate(&root).unwrap();
    let songs = load_songs(&root.join("songs"));
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0].tracks[0].path, root.join("songs/g1/stems/bass.wav"));
    assert!(songs[0].audio.is_file() && songs[0].tracks[0].path.is_file());
    assert!(!root.join("generations").exists() && root.join("legacy").is_dir());
    std::fs::remove_dir_all(root).unwrap();
}

/// A server whose library is one split song (audio.wav, stems drums and bass), under a new id.
async fn with_split_song() -> (Shared, Arc<Fake>, String) {
    let id = new_id();
    let (dir, mut song) = split_song(data_dir());
    write_wav(&dir.join("stems/bass.wav"));
    let to = data_dir().join("songs").join(&id);
    std::fs::rename(&dir, &to).unwrap();
    song.id = id.clone();
    song.audio = to.join("audio.wav");
    song.tracks = ["drums", "bass"].map(|n| Track { name: n.into(), path: to.join(format!("stems/{n}.wav")), peak: 0.4, mix: Default::default() }).into();
    write_song(&to, &song).unwrap();
    let (state, fake) = server();
    (state, fake, id)
}

/// The tests that make `songs/s1` on the way must not do it at the same time.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn samples(path: &Path) -> Vec<i16> {
    studio_synth::file::read_stereo(path).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mix_is_saved_and_exported_as_heard() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let url = format!("/api/songs/{id}");
    let dest_dir = temp_dir();
    let export = async |original| {
        let req = ExportRequest { dest_dir: dest_dir.clone(), format: ExportFormat::Wav, mix: true, original, tracks: Some(vec![]), range: None, daw: false, name: None };
        state.export(&id, req).await.map(|r| samples(&r.written[0]))
    };
    let original = samples(&state.song(&id).await.unwrap().audio);
    assert_eq!(export(false).await.unwrap(), original, "an untouched mix is the original");

    // Drums hard left at half volume, bass muted. Out-of-range values are clamped.
    let mix = r#"{"mix": {"drums": {"volume": 0.5, "pan": -3}, "bass": {"mute": true}}}"#;
    let (code, song) = http(&state, "PATCH", &url, mix).await;
    assert_eq!((code, &song["tracks"][0]["mix"]["pan"]), (StatusCode::OK, &serde_json::json!(-1.0)));
    let expected: Vec<i16> = original.iter().enumerate().map(|(i, s)| if i % 2 == 0 { (*s as f32 * 0.5).round() as i16 } else { 0 }).collect();
    assert_eq!(export(false).await.unwrap(), expected);
    assert_eq!(export(true).await.unwrap(), original);
    // It survives a restart.
    let again = load_songs(&data_dir().join("songs")).into_iter().find(|s| s.id == id).unwrap();
    assert!(again.tracks[1].mix.mute && again.tracks[0].mix.volume == 0.5);

    // One field at a time, as over MCP; two full-scale copies clip instead of wrapping around.
    state.edit_track_mix(&id, "bass", |m| m.mute = false).await.unwrap();
    assert_eq!(state.song(&id).await.unwrap().tracks[0].mix.volume, 0.5);
    state.edit_track_mix(&id, "drums", |m| *m = TrackMix { volume: 9.0, ..Default::default() }).await.unwrap();
    state.edit_track_mix(&id, "bass", |m| m.volume = 9.0).await.unwrap();
    let loud = export(false).await.unwrap();
    assert!(loud.iter().zip(&original).all(|(l, o)| *l == (*o as f32 * 3.0).round() as i16));

    for t in ["drums", "bass"] {
        state.edit_track_mix(&id, t, |m| m.mute = true).await.unwrap();
    }
    assert!(export(false).await.unwrap_err().to_string().contains("nothing to hear"));
    assert_eq!(http(&state, "PATCH", &url, r#"{"mix": {"kazoo": {}}}"#).await.0, StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(dest_dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn renames_and_deletes_songs() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, fake, id) = with_split_song().await;
    let url = format!("/api/songs/{id}");
    assert_eq!(http(&state, "PATCH", &url, r#"{"title": "  New name "}"#).await.1["title"], "New name");
    assert_eq!(http(&state, "PATCH", &url, r#"{"title": " "}"#).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(http(&state, "PATCH", "/api/songs/nope", "{}").await.0, StatusCode::NOT_FOUND);

    // Not while it is being split. (An unsplit song; a generation in front keeps the split queued.)
    fake.finish.store(true, SeqCst);
    let unsplit = finished(&state, &state.submit(generate("x")).await.unwrap().id).await.song_id.unwrap();
    fake.finish.store(false, SeqCst);
    let blocker = state.submit(generate("blocker")).await.unwrap();
    until("the blocker to run", || fake.generating.load(SeqCst)).await;
    let split = state.submit(JobSpec::Split { song_id: unsplit.clone() }).await.unwrap();
    assert_eq!(http(&state, "DELETE", &format!("/api/songs/{unsplit}"), "").await.0, StatusCode::CONFLICT);
    state.cancel(&split.id).unwrap();
    state.cancel(&blocker.id).unwrap();

    let mut events = state.events.subscribe();
    let dir = data_dir().join("songs").join(&id);
    assert!(dir.is_dir());
    assert_eq!(http(&state, "DELETE", &url, "").await.0, StatusCode::OK);
    assert!(!dir.exists() && !data_dir().join(format!("deleted-{id}")).exists());
    assert_eq!(http(&state, "DELETE", &url, "").await.0, StatusCode::NOT_FOUND);
    let mut told = false;
    while let Ok(ev) = events.try_recv() {
        told |= matches!(ev, Event::SongDeleted { id: gone } if gone == id);
    }
    assert!(told);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retake_is_a_new_song() {
    let (state, fake) = server();
    fake.finish.store(true, SeqCst);
    let first = finished(&state, &state.submit(generate("Ballad")).await.unwrap().id).await.song_id.unwrap();
    let url = format!("/api/songs/{first}/retake");
    assert_eq!(http(&state, "POST", &url, r#"{"from_secs": 0.5}"#).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(http(&state, "POST", "/api/songs/nope/retake", r#"{"from_secs": 0}"#).await.0, StatusCode::NOT_FOUND);

    let mut from = first.clone();
    for title in ["Ballad (take 2)", "Ballad (take 3)"] {
        let (code, job) = http(&state, "POST", &format!("/api/songs/{from}/retake"), r#"{"from_secs": 0.25}"#).await;
        assert_eq!(code, StatusCode::OK);
        let done = finished(&state, job["id"].as_str().unwrap()).await;
        let take = state.song(&done.song_id.unwrap()).await.unwrap();
        assert_eq!((take.title.as_str(), take.can_retake), (title, true));
        let SongSource::Generated { retake_of: Some(of), seed: Some(_), .. } = take.source else { panic!() };
        assert_eq!((of.song_id, of.from_secs), (from, 0.25));
        from = take.id;
    }
    assert!(state.song(&first).await.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn beat_grids_are_measured_and_can_be_corrected() {
    let (state, fake) = server();
    fake.finish.store(true, SeqCst);
    let id = finished(&state, &state.submit(generate("half a second")).await.unwrap().id).await.song_id.unwrap();
    let song = state.song(&id).await.unwrap();
    assert!(song.beats_measured && song.beats.is_none(), "too short to have a beat");
    let url = format!("/api/songs/{id}");
    let (_, fixed) = http(&state, "PATCH", &url, r#"{"beats": {"bpm": 120, "first": 2.5, "per_bar": 4}}"#).await;
    assert_eq!(fixed["beats"]["first"], 0.5, "the first bar line of the song");
    assert_eq!(http(&state, "PATCH", &url, r#"{"beats": {"bpm": 0, "first": 0, "per_bar": 4}}"#).await.0, StatusCode::BAD_REQUEST);
}

fn midi_files(id: &str) -> usize {
    std::fs::read_dir(data_dir().join("songs").join(id).join("midi")).map_or(0, |d| d.count())
}

#[tokio::test(flavor = "multi_thread")]
async fn midi_tracks_are_played_mixed_and_exported() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let url = format!("/api/songs/{id}");
    http(&state, "PATCH", &url, r#"{"beats": {"bpm": 240, "first": 0, "per_bar": 4}}"#).await;

    // A note from 0.25 s on (4 beats a second), named like a stem.
    let new = r#"{"name": "drums", "notes": [{"start": 1, "duration": 0.5, "pitch": 69, "velocity": 110}]}"#;
    let (code, song) = http(&state, "POST", &format!("{url}/midi"), new).await;
    assert_eq!(code, StatusCode::OK, "{song}");
    let track = &song["midi"][0];
    assert_eq!(track["name"], "drums 2", "names are unique");
    let played = samples(Path::new(track["path"].as_str().unwrap()));
    assert_eq!(played.len(), 24_000 * 2, "as long as the song");
    let loudest = |s: &[i16]| s.iter().map(|x| x.unsigned_abs()).max().unwrap();
    assert!(loudest(&played[..23_000]) < 10 && loudest(&played[24_000..36_000]) > 1000, "silent, then the note");

    // The exported mix now has it on top of the stems, and it can be exported alone.
    let dest_dir = temp_dir();
    let req = |tracks| ExportRequest { dest_dir: dest_dir.clone(), format: ExportFormat::Wav, mix: true, original: false, tracks, range: None, daw: false, name: Some("x".into()) };
    let written = state.export(&id, req(None)).await.unwrap().written;
    assert_eq!(written.len(), 4);
    let (mix, stem) = (samples(&written[0]), samples(&written[1]));
    let expected = |i: usize| (2 * stem[i] as i32 + played[i] as i32).clamp(-32768, 32767);
    assert!((0..mix.len()).all(|i| (mix[i] as i32 - expected(i)).abs() <= 1));
    state.edit_track_mix(&id, "drums 2", |m| m.mute = true).await.unwrap();
    assert!(!state.song(&id).await.unwrap().is_mixed(), "a muted MIDI track leaves the original as the mix");

    // For a DAW: silence up to a bar line, tempo in the names, the notes as a .mid.
    http(&state, "PATCH", &url, r#"{"beats": {"bpm": 240, "first": 0.25, "per_bar": 4}}"#).await;
    let written = state.export(&id, ExportRequest { daw: true, ..req(None) }).await.unwrap().written;
    let names: Vec<_> = written.iter().map(|p| p.file_name().unwrap().to_str().unwrap()).collect();
    assert_eq!(names, ["x_240bpm-mix.wav", "x_240bpm-drums.wav", "x_240bpm-bass.wav", "x_240bpm-drums-2.wav", "x_240bpm-drums-2.mid"]);
    let padded = samples(&written[1]);
    assert!(padded[..72_000].iter().all(|s| *s == 0) && padded[72_000..] == stem, "0.75 s of silence");
    assert!(state.export(&id, ExportRequest { daw: true, range: Some([0.0, 0.2]), ..req(None) }).await.is_err());
    http(&state, "PATCH", &url, r#"{"beats": {"bpm": 240, "first": 0, "per_bar": 4}}"#).await;

    // Rewrite one bar, transpose, move the grid: the notes keep their time, the mix is kept.
    let track = format!("{url}/midi/drums%202");
    let bar2 = r#"{"range": [4, 8], "notes": [{"start": 5, "duration": 1, "pitch": 60, "velocity": 90}], "transpose": 12}"#;
    let (_, song) = http(&state, "PATCH", &track, bar2).await;
    let pitches: Vec<_> = song["midi"][0]["notes"].as_array().unwrap().iter().map(|n| n["pitch"].clone()).collect();
    assert_eq!((pitches, &song["midi"][0]["mix"]["mute"]), (vec![81.into(), 72.into()], &true.into()));
    let (_, song) = http(&state, "PATCH", &url, r#"{"beats": {"bpm": 120, "first": 0.25, "per_bar": 4}}"#).await;
    assert_eq!(song["midi"][0]["notes"][0], serde_json::json!({"start": 0.0, "duration": 0.25, "pitch": 81, "velocity": 110}));

    assert_eq!(midi_files(&id), 1, "old renderings are removed");
    assert_eq!(http(&state, "PATCH", &track, r#"{"transpose": 100}"#).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(http(&state, "PATCH", &format!("{url}/midi/nope"), "{}").await.0, StatusCode::NOT_FOUND);
    // It survives a restart, and goes away with its file.
    let again = load_songs(&data_dir().join("songs")).into_iter().find(|s| s.id == id).unwrap();
    assert!(again.midi[0].path.is_file());
    assert_eq!(http(&state, "DELETE", &track, "").await.0, StatusCode::OK);
    assert_eq!(midi_files(&id), 0);
    std::fs::remove_dir_all(dest_dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsplit_song_can_have_midi_tracks() {
    let (state, fake) = server();
    fake.finish.store(true, SeqCst);
    let id = finished(&state, &state.submit(generate("x")).await.unwrap().id).await.song_id.unwrap();
    let note = |start| Note { start, duration: 0.5, pitch: 60, velocity: 100 };
    let edit = MidiEdit { name: Some("keys".into()), notes: Some(vec![note(0.5), note(-9.0), note(99.0)]), ..Default::default() };
    let (song, _) = state.write_midi(&id, None, edit, None).await.unwrap();
    assert_eq!(song.layers().iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["audio", "keys"]);
    assert_eq!(song.midi[0].notes.len(), 3, "notes outside the song are kept, just not heard");
    state.edit_track_mix(&id, "audio", |m| m.volume = 0.5).await.unwrap();
    assert!(state.submit(JobSpec::Transcribe { song_id: id.clone(), track: "bass".into() }).await.is_err());
    let bad = MidiEdit { name: Some("bad".into()), notes: Some(vec![Note { duration: f64::NAN, ..note(0.0) }]), ..Default::default() };
    assert!(state.write_midi(&id, None, bad, None).await.is_err());
    assert_eq!(midi_files(&id), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn sounds_are_editable() {
    let (state, fake) = server();
    fake.finish.store(true, SeqCst);
    let id = finished(&state, &state.submit(generate("x")).await.unwrap().id).await.song_id.unwrap();
    let url = format!("/api/songs/{id}/midi");
    let song = |r: (StatusCode, serde_json::Value)| { assert_eq!(r.0, StatusCode::OK, "{}", r.1); r.1 };
    let audio = |s: &serde_json::Value, i: usize| samples(Path::new(s["midi"][i]["path"].as_str().unwrap()));

    let new = r#"{"name": "a", "synth": {"wave1": "square", "cutoff": 99999}, "notes": [{"start": 0, "duration": 0.5, "pitch": 60, "velocity": 100}]}"#;
    let s = song(http(&state, "POST", &url, new).await);
    assert_eq!((&s["midi"][0]["synth"]["wave1"], &s["midi"][0]["synth"]["cutoff"]), (&"square".into(), &16000.0.into()), "limited to what makes sense");
    let bright = audio(&s, 0);
    let s = song(http(&state, "PATCH", &format!("{url}/a"), r#"{"synth": {"wave1": "square", "cutoff": 200}}"#).await);
    assert!(bright != audio(&s, 0));

    let beat = r#"{"name": "beat", "drums": true, "notes": [{"start": 0, "duration": 0.1, "pitch": 36, "velocity": 100}]}"#;
    let s = song(http(&state, "POST", &url, beat).await);
    let plain = audio(&s, 1);
    let s = song(http(&state, "PATCH", &format!("{url}/beat"), r#"{"kit": {"pieces": {"kick": {"tune": 7}}}}"#).await);
    assert!(plain != audio(&s, 1));
    for bad in [r#"{"kit": {"pieces": {"gong": {}}}}"#, r#"{"synth": {"cutof": 5}}"#] {
        assert!(http(&state, "PATCH", &format!("{url}/beat"), bad).await.0.is_client_error(), "{bad}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drum_stem_becomes_a_drum_track() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    // Kicks at 0.1 and 0.3 s, a snare at 0.2 s: played by the drum machine into the stem.
    let hit = |start, pitch| studio_synth::Played { start, end: start + 0.05, pitch, velocity: 110 };
    let audio = studio_synth::drums(&[hit(0.1, 36), hit(0.2, 38), hit(0.3, 36)], &DrumKit::default(), &Default::default(), 0.5);
    let spec = hound::WavSpec { channels: 2, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(data_dir().join("songs").join(&id).join("stems/drums.wav"), spec).unwrap();
    audio.iter().flatten().for_each(|s| w.write_sample((s * 32767.0) as i16).unwrap());
    w.finalize().unwrap();
    let job = state.submit(JobSpec::Transcribe { song_id: id.clone(), track: "drums".into() }).await.unwrap();
    let done = finished(&state, &job.id).await;
    assert_eq!(done.status, JobStatus::Done, "{:?}", done.error);
    let m = &state.song(&id).await.unwrap().midi[0];
    assert!(m.drums && m.mix.mute && m.name == "drums notes");
    let grid = state.song(&id).await.unwrap().grid();
    let hits: Vec<_> = m.notes.iter().map(|n| (n.pitch, (grid.secs(n.start) * 10.0).round() as i32)).collect();
    assert_eq!(hits, [(36, 1), (38, 2), (36, 3)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_changes_are_undone_without_touching_the_rest() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let note = |pitch| Note { start: 0.0, duration: 0.5, pitch, velocity: 100 };
    let now = async || state.song(&id).await.unwrap();
    let edit = |pitch| MidiEdit { notes: Some(vec![note(pitch)]), ..Default::default() };

    let before = now().await;
    let (after, track) = state.write_midi(&id, None, MidiEdit { name: Some("lead".into()), ..edit(60) }, None).await.unwrap();
    state.agent_changed(&before, &after, "new track lead");
    let (after2, _) = state.write_midi(&id, Some(&track), edit(72), None).await.unwrap();
    state.agent_changed(&after, &after2, "notes of lead");
    let before = now().await;
    let after = state.edit_track_mix(&id, "drums", |m| m.mute = true).await.unwrap();
    state.agent_changed(&before, &after, "mix of drums");
    state.agent_changed(&after, &after, "nothing");
    // The user does something of their own in between.
    state.edit_track_mix(&id, "bass", |m| m.pan = 0.5).await.unwrap();

    assert_eq!(state.undo(None, false).await.unwrap().what, "mix of drums");
    assert!(!now().await.tracks[0].mix.mute && now().await.tracks[1].mix.pan == 0.5);
    state.undo(Some(&id), false).await.unwrap();
    assert_eq!(now().await.midi[0].notes[0].pitch, 60);
    assert!(now().await.midi[0].path.is_file());
    state.undo(None, false).await.unwrap();
    assert!(now().await.midi.is_empty() && midi_files(&id) == 0);
    assert!(state.undo(None, false).await.is_err(), "nothing left");
    for _ in 0..3 { state.undo(None, true).await.unwrap(); }
    let s = now().await;
    assert_eq!((s.midi[0].notes[0].pitch, s.midi[0].id == track, s.tracks[0].mix.mute, s.tracks[1].mix.pan), (72, true, true, 0.5));
    assert!(s.midi[0].path.is_file() && midi_files(&id) == 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_view_moves_on_and_follows_commands() {
    let (state, _fake) = server();
    assert!(state.view().is_none());
    let view = View { song_id: Some("s".into()), playing: true, position: 1.0, loop_range: Some((1.0, 1.1)), ..Default::default() };
    assert_eq!(http(&state, "PUT", "/api/view", &serde_json::to_string(&view).unwrap()).await.0, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let at = state.view().unwrap().position;
    assert!((1.0..=1.1).contains(&at), "inside the loop: {at}");
    // An app that follows.
    let mut events = state.events.subscribe();
    let app = state.clone();
    tokio::spawn(async move {
        while let Ok(ev) = events.recv().await {
            if let Event::App(AppCommand::Pause) = ev {
                app.set_view(Some(View { playing: false, ..Default::default() }));
            }
        }
    });
    assert!(!state.steer(vec![AppCommand::Pause], |v| !v.playing).await.unwrap().playing);
}

#[tokio::test(flavor = "multi_thread")]
async fn effects_are_saved_exported_heard_and_undone() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let before = state.song(&id).await.unwrap();
    let body = r#"{"mix": {"drums": {"fx": {"high": -99, "warmth": 0.5}}}}"#;
    let (code, song) = http(&state, "PATCH", &format!("/api/songs/{id}"), body).await;
    assert_eq!((code, &song["tracks"][0]["mix"]["fx"]["high"]), (StatusCode::OK, &serde_json::json!(-15.0)));
    assert!(song["tracks"][1]["mix"].get("fx").is_none(), "no effects, nothing to say");
    let stored = std::fs::read_to_string(data_dir().join("songs").join(&id).join("song.json")).unwrap();
    assert!(stored.contains("warmth"));

    let dest_dir = temp_dir();
    let export = async |original| {
        let req = ExportRequest { dest_dir: dest_dir.clone(), format: ExportFormat::Wav, mix: true, original, tracks: Some(vec!["drums".into()]), range: None, daw: false, name: None };
        state.export(&id, req).await.unwrap().written.iter().map(|p| samples(p)).collect::<Vec<_>>()
    };
    let (dry, wet) = (samples(&before.tracks[0].path), export(false).await);
    let mut expected: Vec<[f32; 2]> = dry.chunks(2).map(|f| [f[0] as f32 / 32768.0, f[1] as f32 / 32768.0]).collect();
    let fx = state.song(&id).await.unwrap().tracks[0].mix.fx;
    studio_synth::chain::apply(&mut expected, &fx, 0.5);
    assert!(wet[1].iter().zip(expected.iter().flatten()).all(|(a, b)| (*a as f32 - b * 32768.0).abs() <= 1.0), "the track with its effects");
    assert!(wet[1] != dry && wet[0] != export(true).await[0]);
    assert_eq!(export(true).await[1], dry, "the original has none");

    let heard = state.describe_sound(&id, Some("drums"), None).await.unwrap();
    let after = state.song(&id).await.unwrap();
    state.agent_changed(&before, &after, "effects of drums");
    state.undo(None, false).await.unwrap();
    assert!(!state.song(&id).await.unwrap().is_mixed());
    assert!(state.describe_sound(&id, Some("drums"), None).await.unwrap() != heard);
    assert_eq!(http(&state, "PATCH", &format!("/api/songs/{id}"), r#"{"mix": {"drums": {"fx": {"warmht": 1}}}}"#).await.0.as_u16() / 100, 4);
    std::fs::remove_dir_all(dest_dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_whole_mix_and_curves_are_exported_and_undone() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let url = format!("/api/songs/{id}");
    http(&state, "PATCH", &url, r#"{"beats": {"bpm": 240, "first": 0, "per_bar": 4}}"#).await;
    let before = state.song(&id).await.unwrap();
    // The bass goes from silence to full over the first beat; the whole mix is turned down.
    let body = r#"{"automation": [{"track": "bass", "param": "volume", "points": [[1, 9], [0, 0]]}], "mix": {"drums": {"mute": true}, "master": {"volume": 0.5}}}"#;
    let (code, song) = http(&state, "PATCH", &url, body).await;
    assert_eq!((code, &song["automation"][0]["points"]), (StatusCode::OK, &serde_json::json!([[0.0, 0.0], [1.0, 1.5]])), "in order, within limits");
    let dest_dir = temp_dir();
    let req = ExportRequest { dest_dir: dest_dir.clone(), format: ExportFormat::Wav, mix: true, original: false, tracks: Some(vec!["bass".into()]), range: None, daw: false, name: None };
    let written = state.export(&id, req).await.unwrap().written;
    let (mix, alone, bass) = (samples(&written[0]), samples(&written[1]), samples(&before.tracks[1].path));
    assert_eq!(alone, bass, "a track alone keeps its own level");
    let loud = |s: &[i16], from: usize| s[from..from + 2400].iter().map(|x| x.unsigned_abs()).max().unwrap() as f32;
    // Half way up: 0.75 of the bass, halved.
    for (at, want) in [(12_000 - 1200, 0.375), (36_000, 0.75)] {
        let ratio = loud(&mix, at) / loud(&bass, at);
        assert!((ratio - want).abs() < 0.05, "at {at}: {ratio}");
    }
    let after = state.song(&id).await.unwrap();
    state.agent_changed(&before, &after, "fade");
    state.undo(None, false).await.unwrap();
    let back = state.song(&id).await.unwrap();
    assert!(back.automation.is_empty() && !back.is_mixed());
    state.undo(None, true).await.unwrap();
    assert_eq!(state.song(&id).await.unwrap().automation, after.automation);
    for bad in [r#"{"automation": [{"track": "kazoo", "param": "volume", "points": []}]}"#, r#"{"automation": [{"track": "bass", "param": "colour", "points": []}]}"#] {
        assert_eq!(http(&state, "PATCH", &url, bad).await.0, StatusCode::BAD_REQUEST);
    }
    std::fs::remove_dir_all(dest_dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn songs_are_rearranged_with_everything_in_them() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let url = format!("/api/songs/{id}");
    // Five bars of 0.1 s (4 beats at 2400 BPM would not do: 1 beat per bar, 0.1 s each).
    let edit = r#"{"beats": {"bpm": 300, "first": 0.1, "per_bar": 1}, "sections": [{"name": "Verse", "bar": 0, "bars": 1}, {"name": "Chorus", "bar": 1, "bars": 9}], "automation": [{"track": "drums", "param": "volume", "points": [[0, 0], [2, 1]]}]}"#;
    let (code, song) = http(&state, "PATCH", &url, edit).await;
    assert_eq!((code, &song["sections"][0]["bars"]), (StatusCode::OK, &1.into()), "{song}");
    let note = |start, pitch| Note { start, duration: 1.0, pitch, velocity: 100 };
    state.write_midi(&id, None, MidiEdit { name: Some("lead".into()), notes: Some(vec![note(0.0, 60), note(1.0, 62)]), ..Default::default() }, None).await.unwrap();

    // Bar 2, then bar 1: 0.2 s each.
    let body = r#"{"parts": [{"name": "Chorus", "bar": 1, "bars": 1}, {"name": "Verse", "bar": 0, "bars": 1}, {"name": "Verse", "bar": 0, "bars": 1}]}"#;
    let (code, new) = http(&state, "POST", &format!("{url}/arrange"), body).await;
    assert_eq!(code, StatusCode::OK, "{new}");
    let new = state.song(new["id"].as_str().unwrap()).await.unwrap();
    let old = state.song(&id).await.unwrap();
    assert_eq!((new.duration_secs, new.beats.unwrap().first, new.title.as_str()), (0.6, 0.0, "S (arranged)"));
    assert_eq!(new.sections.iter().map(|s| (s.name.as_str(), s.bar)).collect::<Vec<_>>(), [("Chorus", 0), ("Verse 1", 1), ("Verse 2", 2)]);
    assert_eq!(new.midi[0].notes.iter().map(|n| (n.start, n.pitch)).collect::<Vec<_>>(), [(0.0, 62), (1.0, 60), (2.0, 60)]);
    assert_eq!(new.automation[0].points, [(0.0, 0.5), (1.0, 1.0), (1.0, 0.0), (2.0, 0.5), (2.0, 0.0), (3.0, 0.5)]);
    for (a, b) in [(&old.audio, &new.audio), (&old.tracks[1].path, &new.tracks[1].path)] {
        let (a, b) = (samples(a), samples(b));
        assert_eq!(b.len(), 28_800 * 2);
        // The old audio from 0.3 s on comes first; its bar 1 begins at 0.2 s in the new one.
        assert_eq!(b[..9000], a[28_800..37_800]);
        assert_eq!(b[19_200 + 2000..38_000], a[9_600 + 2000..28_400]);
    }
    assert!(samples(&new.midi[0].path).len() == 28_800 * 2 && old.midi[0].path.is_file());
    assert_eq!(http(&state, "POST", &format!("{url}/arrange"), r#"{"parts": [{"name": "x", "bar": 1, "bars": 9}]}"#).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn game_layers_add_up_to_the_song() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let song = state.song(&id).await.unwrap();
    assert_eq!(song.game_mix().levels.into_iter().collect::<Vec<_>>(), [("bass".to_string(), 1), ("drums".to_string(), 2)]);
    let dest_dir = temp_dir();
    let req = GameExport { dest_dir: dest_dir.clone(), range: [0.1, 0.3], format: ExportFormat::Wav, name: Some("cave".into()) };
    let written = state.export_game(&id, req.clone()).await.unwrap().written;
    let names: Vec<_> = written.iter().map(|p| p.file_name().unwrap().to_str().unwrap()).collect();
    assert_eq!(names, ["cave_1-calm.wav", "cave_2-danger.wav", "cave.json", "cave-how-to-use.txt"]);
    let (calm, danger) = (samples(&written[0]), samples(&written[1]));
    assert!(calm.len() == 9600 * 2 && danger.len() == calm.len());
    let bass = samples(&song.tracks[0].path);
    assert!(calm[..8000].iter().zip(&bass[9600..]).all(|(a, b)| (a - b).abs() <= 1));
    let info: serde_json::Value = serde_json::from_slice(&std::fs::read(&written[2]).unwrap()).unwrap();
    assert_eq!((&info["loop_samples"], &info["layers"][1]["tracks"][0]), (&9600.into(), &"drums".into()));
    let quiet = GameExport { range: [0.41, 0.49], ..req.clone() };
    let mut wav = hound::WavWriter::create(&song.tracks[0].path, hound::WavSpec { channels: 2, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
    (0..48_000).for_each(|_| wav.write_sample(0i16).unwrap());
    wav.finalize().unwrap();
    let notes = state.export_game(&id, quiet).await.unwrap().notes;
    assert!(notes.len() == 1 && notes[0].contains("danger") && notes[0].contains("drums"), "{notes:?}");
    // OGG keeps the exact length, or loops would drift apart.
    let ogg = state.export_game(&id, GameExport { format: ExportFormat::Ogg, ..req }).await.unwrap().written;
    // The last page says how many samples there are.
    let bytes = std::fs::read(&ogg[0]).unwrap();
    let last = bytes.windows(4).rposition(|w| w == b"OggS").unwrap();
    assert_eq!(i64::from_le_bytes(bytes[last + 6..last + 14].try_into().unwrap()), 9600);
    let bad = http(&state, "PATCH", &format!("/api/songs/{id}"), r#"{"game": {"names": ["a"], "levels": {"bass": 2}}}"#).await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(dest_dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn samples_are_cut_from_songs_and_played() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let body = format!(r#"{{"name": "My Snare!", "song_id": "{id}", "track": "drums", "range": [0.1, 0.2]}}"#);
    let (code, made) = http(&state, "POST", "/api/samples", &body).await;
    assert_eq!((code, &made["name"]), (StatusCode::OK, &"my-snare".into()), "{made}");
    assert!(http(&state, "GET", "/api/samples", "").await.1.as_array().unwrap().contains(&"my-snare".into()));
    let url = format!("/api/songs/{id}/midi");
    let beat = |samples: &str| format!(r#"{{"name": "beat", "drums": true, "notes": [{{"start": 0, "duration": 0.1, "pitch": 38, "velocity": 127}}], "kit": {{"reverb": 0, "samples": {samples}}}}}"#);
    let sound = |s: serde_json::Value| samples(Path::new(s["midi"].as_array().unwrap().last().unwrap()["path"].as_str().unwrap()));
    let (code, song) = http(&state, "POST", &url, &beat(r#"{"snare": "my-snare"}"#)).await;
    assert_eq!(code, StatusCode::OK, "{song}");
    let mine = sound(song);
    assert!(mine[4800..9000].iter().any(|x| x.abs() > 8000) && mine[11_000..].iter().all(|x| *x == 0), "0.1 s of the tone");
    let plain = sound(http(&state, "POST", &url, &beat("{}")).await.1);
    assert!(plain != mine);
    for bad in [r#"{"snare": "../secret"}"#, r#"{"gong": "my-snare"}"#] {
        assert_eq!(http(&state, "POST", &url, &beat(bad)).await.0, StatusCode::BAD_REQUEST);
    }
    let long = format!(r#"{{"name": "x", "song_id": "{id}", "range": [0, 60]}}"#);
    assert_eq!(http(&state, "POST", "/api/samples", &long).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn old_songs_are_compressed_without_changing_a_sample() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let old = state.song(&id).await.unwrap();
    let (audio, bass) = (samples(&old.audio), samples(&old.tracks[1].path));
    // A song whose audio can't be read keeps what it has.
    let (bad_state_file, good) = (old.tracks[0].path.clone(), std::fs::read(&old.tracks[0].path).unwrap());
    std::fs::write(&bad_state_file, b"broken").unwrap();
    state.clone().compress_library().await;
    assert_eq!(state.song(&id).await.unwrap().audio, old.audio);
    assert!(old.audio.is_file() && old.tracks[1].path.is_file());
    std::fs::write(&bad_state_file, good).unwrap();

    state.clone().compress_library().await;
    let new = state.song(&id).await.unwrap();
    assert!(new.audio.ends_with("audio.flac") && new.tracks[1].path.ends_with("stems/bass.flac"));
    assert!(samples(&new.audio) == audio && samples(&new.tracks[1].path) == bass);
    assert!(!old.audio.exists() && !old.tracks[1].path.exists(), "the WAVs are gone");
    // After a restart too.
    let again = load_songs(&data_dir().join("songs")).into_iter().find(|s| s.id == id).unwrap();
    assert_eq!(again.tracks[1].path, new.tracks[1].path);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_split_keeps_the_song() {
    let _one = ONE_AT_A_TIME.lock().await;
    let (state, _fake, id) = with_split_song().await;
    let unsplit = |s: &mut Song| {
        s.tracks.clear();
        Ok(())
    };
    state.change_song(&id, unsplit).await.unwrap();
    let wav = data_dir().join("songs").join(&id).join("audio.wav");
    for format in ["wav", "flac"] {
        let before = state.song(&id).await.unwrap();
        assert!(before.audio.ends_with(format!("audio.{format}")));
        let audio = samples(&before.audio);
        let job = finished(&state, &state.submit(JobSpec::Split { song_id: id.clone() }).await.unwrap().id).await;
        assert_eq!(job.status, JobStatus::Failed, "{job:?}");
        let after = state.song(&id).await.unwrap();
        assert!(after.audio == before.audio && samples(&after.audio) == audio, "{format}");
        assert_eq!(wav.exists(), format == "wav", "only the copy made for the splitter goes away");
        state.clone().compress_library().await;
    }
}

/// A split song (drums and bass) in the library's folder, for tests that put it in a server themselves.
/// FLACs: servers of other tests share the folder, and compress the WAVs they find.
pub(crate) fn song_on_disk(id: &str) -> Song {
    let dir = data_dir().join("songs").join(id);
    std::fs::create_dir_all(dir.join("stems")).unwrap();
    write_wav(&dir.join("audio.flac"));
    let track = |n: &str| {
        let path = dir.join(format!("stems/{n}.flac"));
        write_wav(&path);
        Track { name: n.into(), path, peak: 0.4, mix: Default::default() }
    };
    let tracks = vec![track("drums"), track("bass")];
    Song { id: id.into(), audio: dir.join("audio.flac"), tracks, ..split_song(&data_dir().join(format!("template-{id}"))).1 }
}

async fn server_with(song: Song) -> (Shared, Arc<Fake>) {
    let (state, fake) = server();
    *state.songs.write().await = vec![song];
    (state, fake)
}

fn notes_track(name: &str, start: f64) -> MidiEdit {
    MidiEdit { name: Some(name.into()), notes: Some(vec![Note { start, duration: 0.5, pitch: 60, velocity: 100 }]), ..Default::default() }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_track_takes_the_name_of_the_whole_mix() {
    let (state, _fake) = server_with(song_on_disk("t-master")).await;
    let (song, id) = state.write_midi("t-master", None, notes_track("master", 0.0), None).await.unwrap();
    assert_eq!(song.midi[0].name, "master 2");
    let (song, _) = state.write_midi("t-master", Some(&id), MidiEdit { name: Some("master".into()), ..Default::default() }, None).await.unwrap();
    assert_eq!(song.midi[0].name, "master 2");
}

#[tokio::test(flavor = "multi_thread")]
async fn undoing_the_first_beat_grid_takes_it_away() {
    let mut song = song_on_disk("t-grid");
    song.automation = vec![Automation { track: "drums".into(), param: "volume".into(), points: vec![(0.0, 1.0), (1.0, 0.0)] }];
    let (state, _fake) = server_with(song).await;
    let (before, _) = state.write_midi("t-grid", None, notes_track("lead", 0.5), None).await.unwrap();
    let grid = Beats { bpm: 90.0, first: 0.2, per_bar: 3 };
    let after = state.edit_song("t-grid", SongEdit { beats: Some(grid), ..Default::default() }).await.unwrap();
    state.agent_changed(&before, &after, "beat grid");
    state.undo(None, false).await.unwrap();
    let undone = state.song("t-grid").await.unwrap();
    assert!(undone.beats.is_none() && !undone.beats_by_hand);
    assert!((undone.midi[0].notes[0].start - 0.5).abs() < 1e-9 && (undone.automation[0].points[1].0 - 1.0).abs() < 1e-9);
    state.undo(None, true).await.unwrap();
    let redone = state.song("t-grid").await.unwrap();
    assert!(redone.beats == Some(grid) && redone.beats_by_hand);
    assert!((grid.secs(redone.midi[0].notes[0].start) - 0.25).abs() < 1e-9);
}

#[tokio::test(flavor = "multi_thread")]
async fn exports_survive_notes_that_change_meanwhile() {
    let (state, _fake) = server_with(song_on_disk("t-export")).await;
    let (_, track) = state.write_midi("t-export", None, notes_track("lead", 0.0), None).await.unwrap();
    let dest_dir = temp_dir();
    let writer = {
        let (state, track) = (state.clone(), track.clone());
        tokio::spawn(async move {
            for i in 0..40 {
                let edit = MidiEdit { transpose: Some(if i % 2 == 0 { 1 } else { -1 }), ..Default::default() };
                state.write_midi("t-export", Some(&track), edit, None).await.unwrap();
            }
        })
    };
    while !writer.is_finished() {
        let req = ExportRequest { dest_dir: dest_dir.clone(), format: ExportFormat::Wav, mix: true, original: false, tracks: None, range: None, daw: false, name: None };
        state.export("t-export", req).await.unwrap();
        let game = GameExport { dest_dir: dest_dir.clone(), range: [0.0, 0.5], format: ExportFormat::Wav, name: None };
        state.export_game("t-export", game).await.unwrap();
    }
    writer.await.unwrap();
    std::fs::remove_dir_all(dest_dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_song_is_split_once_and_kept_while_a_job_needs_it() {
    let mut song = song_on_disk("t-busy");
    let tracks = std::mem::take(&mut song.tracks);
    song.can_retake = true;
    let (state, fake) = server_with(song).await;
    // Something long in front, so that the others stay queued.
    let blocker = state.submit(generate("blocker")).await.unwrap();
    until("the blocker to run", || fake.generating.load(SeqCst)).await;
    let split = || {
        let state = state.clone();
        tokio::spawn(async move { state.submit(JobSpec::Split { song_id: "t-busy".into() }).await })
    };
    let mut queued = vec![];
    for asked in (0..16).map(|_| split()).collect::<Vec<_>>() {
        queued.extend(asked.await.unwrap().ok());
    }
    assert_eq!(queued.len(), 1, "of sixteen at once");
    let refused = async || http(&state, "DELETE", "/api/songs/t-busy", "").await.0 == StatusCode::CONFLICT;
    assert!(refused().await);

    // It was split some other way before the job's turn: its tracks and their mix stay.
    state.change_song("t-busy", |s| { s.tracks = tracks; s.tracks[0].mix.volume = 0.5; Ok(()) }).await.unwrap();
    state.cancel(&blocker.id).unwrap();
    let job = finished(&state, &queued[0].id).await;
    assert!(job.status == JobStatus::Failed && job.error.unwrap().contains("already split"));
    assert_eq!(state.song("t-busy").await.unwrap().tracks[0].mix.volume, 0.5);

    // Retakes and transcriptions read its files too.
    fake.generating.store(false, SeqCst);
    for spec in [JobSpec::Retake { song_id: "t-busy".into(), from_secs: 0.1, seed: None }, JobSpec::Transcribe { song_id: "t-busy".into(), track: "bass".into() }] {
        let blocker = state.submit(generate("blocker")).await.unwrap();
        until("the blocker to run", || fake.generating.load(SeqCst)).await;
        let job = state.submit(spec).await.unwrap();
        assert!(refused().await);
        state.cancel(&job.id).unwrap();
        state.cancel(&blocker.id).unwrap();
        finished(&state, &blocker.id).await;
        until("the blocker to end", || !fake.generating.load(SeqCst)).await;
    }
    assert_eq!(http(&state, "DELETE", "/api/songs/t-busy", "").await.0, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pickup_stays_in_front_of_the_first_bar() {
    let mut song = song_on_disk("t-pickup");
    song.beats = Some(Beats { bpm: 300.0, first: 0.1, per_bar: 1 });
    song.automation = vec![Automation { track: "drums".into(), param: "volume".into(), points: vec![(-0.4, 0.2), (0.0, 1.0)] }];
    let (state, _fake) = server_with(song).await;
    state.write_midi("t-pickup", None, notes_track("lead", -0.25), None).await.unwrap();
    let part = |bar| Section { name: "A".into(), bar, bars: 1 };
    let new = state.arrange("t-pickup", ArrangeRequest { parts: vec![part(0), part(0)], title: None }).await.unwrap();
    assert_eq!(new.midi[0].notes.iter().map(|n| n.start).collect::<Vec<_>>(), [-0.25], "once, in front");
    assert_eq!(new.automation[0].points[0], (-0.4, 0.2));
    let new = state.arrange("t-pickup", ArrangeRequest { parts: vec![part(1), part(0)], title: None }).await.unwrap();
    assert!(new.midi[0].notes.is_empty() && new.automation[0].points[0].0 == 0.0, "not when the song begins elsewhere");
}

#[tokio::test(flavor = "multi_thread")]
async fn game_layers_say_what_they_are() {
    let (state, _fake) = server_with(song_on_disk("t-game")).await;
    let dest_dir = temp_dir();
    let body = |format: &str| format!(r#"{{"dest_dir": "{}", "range": [0.1, 9], "format": "{format}", "name": "x"}}"#, dest_dir.display());
    assert_eq!(http(&state, "POST", "/api/songs/t-game/game", &body("mp3")).await.0, StatusCode::BAD_REQUEST, "over REST too");
    assert_eq!(http(&state, "POST", "/api/songs/t-game/game", &body("wav")).await.0, StatusCode::OK);
    let info: serde_json::Value = serde_json::from_slice(&std::fs::read(dest_dir.join("x.json")).unwrap()).unwrap();
    // The song ends at 0.5 s.
    assert_eq!((info["loop_samples"].as_u64(), info["loop_seconds"].as_f64(), info["bars"].as_f64()), (Some(19_200), Some(0.4), Some(0.2)));
    std::fs::remove_dir_all(dest_dir).unwrap();
}

#[test]
fn old_curves_of_the_whole_audio_go_when_a_song_is_split() {
    let mut song = song_on_disk("t-curves");
    let curve = |track: &str| Automation { track: track.into(), param: "volume".into(), points: vec![(0.0, 0.5)] };
    song.automation = vec![curve(AUDIO_LAYER), curve("bass")];
    write_song(song.audio.parent().unwrap(), &song).unwrap();
    let read = load_songs(&data_dir().join("songs")).into_iter().find(|s| s.id == "t-curves").unwrap();
    assert_eq!(read.automation, [curve("bass")]);
}

#[test]
fn a_silent_solo_still_changes_the_mix() {
    let mut song = song_on_disk("t-solo");
    song.midi = vec![MidiTrack { id: "m".into(), name: "lead".into(), program: 0, drums: false, synth: None, kit: None, notes: vec![], path: PathBuf::new(), mix: TrackMix { volume: 0.0, ..Default::default() } }];
    assert!(!song.is_mixed());
    song.midi[0].mix.solo = true;
    assert!(song.is_mixed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_never_hangs_up_does_not_keep_the_server() {
    let (state, _fake) = server();
    let stopping = CancellationToken::new();
    // An MCP client, and a request that takes for ever.
    let forever = axum::Router::new().route("/forever", axum::routing::get(async || std::future::pending::<()>().await));
    let app = crate::mcp::routes(state.clone(), stopping.clone()).with_state(state).merge(forever);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = tokio::spawn(crate::serve(listener, app, stopping.clone()));
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    use tokio::io::AsyncWriteExt;
    client.write_all(b"GET /forever HTTP/1.1\r\nhost: localhost\r\n\r\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    stopping.cancel();
    tokio::time::timeout(Duration::from_secs(8), served).await.expect("it hangs").unwrap().unwrap();
}
