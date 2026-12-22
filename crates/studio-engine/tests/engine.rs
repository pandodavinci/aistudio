//! The music backend against a fake engine process (`fake_engine.py`): crash, cancel, cleanup.
//! No GPU or weights. Unix only: the fake is an executable script.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::Duration;
use studio_core::{GenerateRequest, ModelState};
use studio_engine::backend::{AceEngineBackend, AceVariant, ProgressFn};
use studio_engine::{CancellationToken, Cancelled, FlashConfig, MusicBackend};

struct Fixture {
    dir: PathBuf,
    backend: AceEngineBackend,
}

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("studio-engine-{}", uuid::Uuid::new_v4().simple()));
        let models = dir.join("models");
        std::fs::create_dir_all(models.join("dit")).unwrap();
        std::fs::write(models.join("dit/config.json"), "{}").unwrap();
        let cfg = FlashConfig {
            python: Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_engine.py"),
            models,
            out: dir.join("out"),
            bits: 8,
            log_file: dir.join("engine.log"),
            extra_args: vec![],
            custom_python: true,
            custom_models: true,
        };
        Self { backend: AceEngineBackend::new(AceVariant::Flash, Some(cfg)), dir }
    }

    async fn generate(&self, caption: &str, cancel: &CancellationToken, progress: ProgressFn) -> anyhow::Result<f64> {
        let req = GenerateRequest { caption: caption.into(), ..Default::default() };
        let wav = self.dir.join("out.wav");
        let work = self.backend.generate(&req, &wav, progress, cancel);
        // Everything here must be quick: a hang is a failure.
        tokio::time::timeout(Duration::from_secs(30), work).await.expect("timed out").map(|g| g.duration_secs)
    }

    /// Pids of every engine started so far, and of their children.
    fn pids(&self) -> Vec<i32> {
        let text = std::fs::read_to_string(self.dir.join("out/pids")).unwrap_or_default();
        text.split_whitespace().map(|p| p.parse().unwrap()).collect()
    }

    async fn assert_all_dead(&self) {
        assert!(!self.pids().is_empty());
        for pid in self.pids() {
            assert_dead(pid).await;
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// What `ps` says of a process ("S", "R+", "Z"…, and its command); empty if there is none. Linux and macOS.
fn process_state(pid: i32) -> String {
    let out = std::process::Command::new("ps").args(["-o", "stat=,command=", "-p", &pid.to_string()]).output().expect("run ps");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

async fn assert_dead(pid: i32) {
    let mut state = String::new();
    for _ in 0..50 {
        state = process_state(pid);
        // Gone, or a zombie: dead, and waiting for us to take note of it.
        if state.is_empty() || state.starts_with('Z') {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("process {pid} is still running: {state}");
}

#[tokio::test]
async fn the_check_for_dead_processes_sees_running_ones() {
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let pid = child.id() as i32;
    assert!(!process_state(pid).is_empty() && !process_state(pid).starts_with('Z'));
    child.kill().unwrap();
    // Not waited for yet: a zombie counts as dead.
    assert_dead(pid).await;
    child.wait().unwrap();
    assert!(process_state(pid).is_empty());
}

fn quiet() -> ProgressFn {
    Box::new(|_, _| {})
}

/// Cancels the token when `stage` is reported.
fn cancel_at(stage: &'static str, cancel: &CancellationToken) -> ProgressFn {
    let cancel = cancel.clone();
    Box::new(move |s, _| {
        if s == stage {
            cancel.cancel();
        }
    })
}

#[tokio::test]
async fn recovers_after_the_engine_dies() {
    let f = Fixture::new();
    let never = CancellationToken::new();
    let err = f.generate("crash", &never, quiet()).await.unwrap_err();
    assert!(!err.is::<Cancelled>() && err.to_string().contains("stopped unexpectedly"), "{err}");
    assert_eq!(f.backend.state(), ModelState::Unloaded);
    // Its orphaned child would keep the VRAM.
    f.assert_all_dead().await;

    assert_eq!(f.generate("ok", &never, quiet()).await.unwrap(), 0.1);
    assert_eq!(f.backend.state(), ModelState::Ready);

    // Killed while idle: noticed without a request, and the next generation works.
    unsafe { libc::kill(f.pids()[2], libc::SIGKILL) };
    for _ in 0..50 {
        if !f.backend.is_loaded() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(f.backend.state(), ModelState::Unloaded);
    f.generate("ok", &never, quiet()).await.unwrap();
    f.backend.unload().await;
    assert_eq!(f.backend.state(), ModelState::Unloaded);
    f.assert_all_dead().await;
}

#[tokio::test]
async fn cancel_while_loading_stops_the_load() {
    let f = Fixture::new();
    std::fs::write(f.dir.join("models/never-ready"), "").unwrap();
    let cancel = CancellationToken::new();
    let work = f.generate("ok", &cancel, quiet());
    let click = async {
        while f.pids().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(f.backend.state(), ModelState::Loading);
        cancel.cancel();
    };
    let (res, ()) = tokio::join!(work, click);
    assert!(res.unwrap_err().is::<Cancelled>());
    assert_eq!(f.backend.state(), ModelState::Unloaded);
    f.assert_all_dead().await;
}

#[tokio::test]
async fn cancel_while_generating_keeps_the_model_loaded() {
    let f = Fixture::new();
    let cancel = CancellationToken::new();
    let err = f.generate("slow", &cancel, cancel_at("music", &cancel)).await.unwrap_err();
    assert!(err.is::<Cancelled>(), "{err}");
    assert_eq!(f.backend.state(), ModelState::Ready);
    f.generate("ok", &CancellationToken::new(), quiet()).await.unwrap();
    assert_eq!(f.pids().len(), 2, "one engine served both");
}

#[tokio::test]
async fn cancel_works_when_the_engine_does_not_answer() {
    let f = Fixture::new();
    // Before the computation: nothing to stop, the engine stays.
    let cancel = CancellationToken::new();
    let (res, ()) = tokio::join!(f.generate("mute", &cancel, quiet()), async {
        while f.backend.state() != ModelState::Ready {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        cancel.cancel();
    });
    assert!(res.unwrap_err().is::<Cancelled>());
    assert_eq!(f.backend.state(), ModelState::Ready);
    // In the middle of it: the engine goes, and the next generation has a new one.
    let cancel = CancellationToken::new();
    let err = f.generate("deaf", &cancel, cancel_at("music", &cancel)).await.unwrap_err();
    assert!(err.is::<Cancelled>(), "{err}");
    assert_eq!(f.backend.state(), ModelState::Unloaded);
    f.assert_all_dead().await;
    f.generate("ok", &CancellationToken::new(), quiet()).await.unwrap();
}

#[tokio::test]
async fn dropping_the_backend_kills_the_engine() {
    let f = Fixture::new();
    f.generate("ok", &CancellationToken::new(), quiet()).await.unwrap();
    let pids = f.pids();
    drop(f);
    for pid in pids {
        assert_dead(pid).await;
    }
}

#[tokio::test]
async fn retake_keeps_the_beginning() {
    let f = Fixture::new();
    let never = CancellationToken::new();
    f.generate("ok", &never, quiet()).await.unwrap();
    // The library's layout: audio.wav with the retake files beside it.
    std::fs::rename(f.dir.join("out.wav"), f.dir.join("audio.wav")).unwrap();
    assert!(studio_engine::backend::can_retake(&f.dir));
    let take = studio_engine::backend::Retake { song_id: "s".into(), audio: f.dir.join("audio.wav"), song_dir: f.dir.clone(), from_secs: 0.05, seed: 42 };
    let new = f.dir.join("take/audio.flac");
    std::fs::create_dir_all(new.parent().unwrap()).unwrap();
    let out = f.backend.retake(&take, &new, quiet(), &never).await.unwrap();
    assert_eq!((out.seed, out.duration_secs), (Some(42), 0.1));
    let samples: Vec<i16> = studio_synth::file::read_stereo(&new).unwrap();
    assert!(samples[..4800].iter().all(|s| (*s - 8191).abs() <= 1), "kept");
    assert!(samples[4800..].iter().all(|s| (*s - 16383).abs() <= 1), "new");
    assert!(studio_engine::backend::can_retake(new.parent().unwrap()), "a take can be retaken again");
    assert_eq!(std::fs::read_dir(f.dir.join("out/versions")).unwrap().count(), 0, "no session folders left");
}

/// The only test here that runs the stem worker, so it may set the variable that selects `uv`.
#[tokio::test]
async fn dropping_a_split_kills_the_worker_and_its_scratch_files() {
    let dir = std::env::temp_dir().join(format!("studio-stems-{}", uuid::Uuid::new_v4().simple()));
    let out = dir.join("song");
    std::fs::create_dir_all(&out).unwrap();
    // Like `uv run python …`: the work happens in a child.
    let uv = dir.join("uv");
    std::fs::write(&uv, format!("#!/bin/sh\nmkdir '{0}/sep_x'\nsleep 60 &\necho $! > '{0}/pid'\nwait\n", out.display())).unwrap();
    std::fs::set_permissions(&uv, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("STUDIO_UV", &uv) };

    let pid = async {
        loop {
            if let Some(pid) = std::fs::read_to_string(out.join("pid")).ok().and_then(|p| p.trim().parse::<i32>().ok()) {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let pid = tokio::select! {
        _ = studio_engine::stems::separate(Path::new("x.wav"), &out, quiet()) => panic!("ended early"),
        pid = pid => pid,
    };
    assert_dead(pid).await;
    assert!(!out.join("sep_x").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
