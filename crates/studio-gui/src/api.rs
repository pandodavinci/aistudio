//! Client of studiod: blocking ureq calls in background threads, results land in the `Inbox`.
use crate::waveform::Loaded;
use studio_core::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Server address: 127.0.0.1 on `STUDIO_PORT` (same variable as studiod), default 7777.
pub fn base() -> &'static str {
    static BASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BASE.get_or_init(|| {
        let port = std::env::var("STUDIO_PORT").ok().and_then(|p| p.parse::<u16>().ok()).unwrap_or(studio_core::DEFAULT_PORT);
        format!("http://127.0.0.1:{port}")
    })
}

pub enum Msg {
    Online(bool),
    /// Redraw tick (elapsed timers).
    Tick,
    Songs(Vec<Song>),
    Jobs(Vec<Job>),
    MusicModels(Vec<ModelInfo>),
    Models(ModelState),
    Event(Event),
    Notice(String),
    /// (song load generation, data) of the full mix
    FullLoaded(u64, Result<Loaded, String>),
    /// (lane load generation, track index, data)
    TrackLoaded(u64, usize, Result<Loaded, String>),
    /// Playback reached the end or was paused by the audio side.
    Ended,
    /// Autotest: check that the playback position advanced.
    AutotestCheck,
    /// Export finished: written files, or the error.
    Exported(Result<ExportResult, String>),
}

#[derive(Default)]
pub struct Inbox {
    q: Mutex<Vec<Msg>>,
    waker: Mutex<Option<rune::Waker>>,
}

impl Inbox {
    pub fn set_waker(&self, w: rune::Waker) { *self.waker.lock().unwrap() = Some(w); }
    pub fn push(&self, m: Msg) {
        self.q.lock().unwrap().push(m);
        if let Some(w) = self.waker.lock().unwrap().as_ref() { w(); }
    }
    pub fn drain(&self) -> Vec<Msg> { std::mem::take(&mut *self.q.lock().unwrap()) }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false).build().into()
}

fn get<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    agent().get(format!("{}{path}", base())).call().map_err(|e| e.to_string())?
        .body_mut().read_json::<T>().map_err(|e| e.to_string())
}

/// Fire-and-forget POST; reports failures as a notice.
pub fn post(inbox: &Arc<Inbox>, path: String, body: serde_json::Value, what: &'static str) {
    let inbox = inbox.clone();
    std::thread::spawn(move || {
        crate::log!("POST {path} {body}");
        match agent().post(format!("{}{path}", base())).send_json(&body) {
            Ok(mut r) => {
                let status = r.status().as_u16();
                let text = r.body_mut().read_to_string().unwrap_or_default();
                crate::log!("POST {path} -> {status} {text}");
                if status < 300 {
                    inbox.push(Msg::Notice(format!("{what}: accepted")));
                } else {
                    let err = serde_json::from_str::<serde_json::Value>(&text).ok()
                        .and_then(|v| v["error"].as_str().map(str::to_string)).unwrap_or(text);
                    inbox.push(Msg::Notice(format!("{what} failed: {err}")));
                }
            }
            Err(e) => {
                crate::log!("POST {path} -> error {e}");
                inbox.push(Msg::Notice(format!("{what} failed: {e}")));
            }
        }
    });
}

pub fn import_path(inbox: &Arc<Inbox>, p: &std::path::Path, split: bool) {
    let body = serde_json::to_value(ImportRequest { path: p.to_path_buf(), split }).unwrap();
    post(inbox, "/api/import".into(), body, "import");
}
pub fn split_song(inbox: &Arc<Inbox>, id: &str) {
    post(inbox, format!("/api/songs/{id}/split"), serde_json::json!({}), "split");
}
pub fn generate(inbox: &Arc<Inbox>, req: &GenerateRequest) {
    post(inbox, "/api/generate".into(), serde_json::to_value(req).unwrap(), "generate");
}
/// Export runs synchronously on the server (a few seconds per minute of audio): own thread,
/// long timeout, result as `Msg::Exported`.
pub fn export(inbox: &Arc<Inbox>, song_id: &str, req: &ExportRequest) {
    let (inbox, path, body) = (inbox.clone(), format!("/api/songs/{song_id}/export"), serde_json::to_value(req).unwrap());
    std::thread::spawn(move || {
        crate::log!("POST {path} {body}");
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(600))).http_status_as_error(false).build().into();
        let res = match agent.post(format!("{}{path}", base())).send_json(&body) {
            Ok(mut r) => {
                let status = r.status().as_u16();
                let text = r.body_mut().read_to_string().unwrap_or_default();
                crate::log!("POST {path} -> {status} {text}");
                if status < 300 {
                    serde_json::from_str::<ExportResult>(&text).map_err(|e| e.to_string())
                } else {
                    Err(serde_json::from_str::<serde_json::Value>(&text).ok()
                        .and_then(|v| v["error"].as_str().map(str::to_string)).unwrap_or(text))
                }
            }
            Err(e) => { crate::log!("POST {path} -> error {e}"); Err(e.to_string()) }
        };
        inbox.push(Msg::Exported(res));
    });
}

/// Show a folder in the system file manager.
pub fn open_folder(dir: &std::path::Path) {
    #[cfg(windows)]
    let cmd = "explorer";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = "xdg-open";
    if let Err(e) = std::process::Command::new(cmd).arg(dir).spawn() {
        crate::log!("open folder {}: {e}", dir.display());
    }
}

pub fn unload(inbox: &Arc<Inbox>) { post(inbox, "/api/models/unload".into(), serde_json::json!({}), "unload"); }

fn refresh(inbox: &Inbox) {
    if let Ok(v) = get::<Vec<Song>>("/api/songs") { inbox.push(Msg::Songs(v)); }
    if let Ok(v) = get::<Vec<Job>>("/api/jobs") { inbox.push(Msg::Jobs(v)); }
    if let Ok(v) = get::<Vec<ModelInfo>>("/api/music-models") { inbox.push(Msg::MusicModels(v)); }
    if let Ok(v) = get::<serde_json::Value>("/api/models") {
        if let Some(st) = v.get("state").and_then(|s| serde_json::from_value(s.clone()).ok()) { inbox.push(Msg::Models(st)); }
    }
}

/// Health check + WebSocket events; reconnects quietly forever.
pub fn spawn_net(inbox: Arc<Inbox>) {
    std::thread::spawn(move || loop {
        if get::<serde_json::Value>("/api/health").is_ok() {
            inbox.push(Msg::Online(true));
            refresh(&inbox);
            let ws = tungstenite::connect(format!("ws://{}/api/events", &base()[7..]));
            if let Err(e) = &ws { crate::log!("events websocket failed: {e}"); }
            if let Ok((mut ws, _)) = ws {
                crate::log!("events websocket connected");
                loop {
                    match ws.read() {
                        Ok(tungstenite::Message::Text(t)) => {
                            if let Ok(ev) = serde_json::from_str::<Event>(t.as_str()) { inbox.push(Msg::Event(ev)); }
                        }
                        Ok(tungstenite::Message::Close(_)) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            }
            inbox.push(Msg::Online(false));
        } else {
            inbox.push(Msg::Online(false));
        }
        std::thread::sleep(Duration::from_secs(2));
    });
}
