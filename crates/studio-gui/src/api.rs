//! Client of studiod: blocking ureq calls in background threads, results land in the `Inbox`.
use crate::waveform::Loaded;
use studio_core::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Server address: 127.0.0.1 on `STUDIO_PORT` (same variable as studiod), default 7777.
pub fn base() -> &'static str {
    static BASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BASE.get_or_init(|| {
        // Unit tests must never reach the user's running server: nothing listens on port 1.
        if cfg!(test) { return "http://127.0.0.1:1".into(); }
        let port = std::env::var("STUDIO_PORT").ok().and_then(|p| p.parse::<u16>().ok()).unwrap_or(studio_core::DEFAULT_PORT);
        format!("http://127.0.0.1:{port}")
    })
}

/// A job the GUI asked the server for.
pub enum Ask {
    Generate,
    Retake,
    Import,
    Transcribe,
    /// Of this song.
    Split(String),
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
    /// The server's answer to a job request: the queued job, or the error. Always comes.
    Asked(Ask, Result<Job, String>),
    /// The server's answer to cancelling this job. The job's events say when it has stopped.
    CancelAsked(String, Result<Job, String>),
    /// Time to save the mix the user changed.
    SaveMix,
    /// Renaming, saving the mix or deleting did not work ("rename failed: …"). Success comes as an event.
    EditFailed(String),
    /// Export of this song finished: written files, or the error.
    Exported(String, Result<ExportResult, String>),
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

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(timeout_secs))).http_status_as_error(false).build().into()
}

fn get<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    agent(10).get(format!("{}{path}", base())).call().map_err(|e| e.to_string())?
        .body_mut().read_json::<T>().map_err(|e| e.to_string())
}

/// Send `method` (POST, PATCH or DELETE) and wait: the answer, or the server's error text.
fn send<T: serde::de::DeserializeOwned>(method: &str, path: &str, body: &serde_json::Value, timeout_secs: u64) -> Result<T, String> {
    crate::log!("{method} {path} {body}");
    let (agent, url) = (agent(timeout_secs), format!("{}{path}", base()));
    let res = match method {
        "PATCH" => agent.patch(url).send_json(body),
        "DELETE" => agent.delete(url).call(),
        _ => agent.post(url).send_json(body),
    };
    match res {
        Ok(mut r) => {
            let status = r.status().as_u16();
            let text = r.body_mut().read_to_string().unwrap_or_default();
            crate::log!("{method} {path} -> {status} {text}");
            if status < 300 {
                serde_json::from_str::<T>(&text).map_err(|e| e.to_string())
            } else {
                Err(serde_json::from_str::<serde_json::Value>(&text).ok()
                    .and_then(|v| v["error"].as_str().map(str::to_string)).unwrap_or(text))
            }
        }
        Err(e) => { crate::log!("{method} {path} -> error {e}"); Err(e.to_string()) }
    }
}

/// POST on its own thread; `done` turns the result into a message.
fn post<T: serde::de::DeserializeOwned>(
    inbox: &Arc<Inbox>, path: String, body: impl serde::Serialize, timeout_secs: u64,
    done: impl FnOnce(Result<T, String>) -> Msg + Send + 'static,
) {
    let inbox = inbox.clone();
    let body = serde_json::to_value(body).unwrap();
    std::thread::spawn(move || inbox.push(done(send("POST", &path, &body, timeout_secs))));
}

pub fn import_path(inbox: &Arc<Inbox>, p: &std::path::Path, split: bool) {
    post(inbox, "/api/import".into(), ImportRequest { path: p.to_path_buf(), split }, 10, |r| Msg::Asked(Ask::Import, r));
}
pub fn split_song(inbox: &Arc<Inbox>, id: &str) {
    let ask = Ask::Split(id.to_string());
    post(inbox, format!("/api/songs/{id}/split"), serde_json::json!({}), 10, |r| Msg::Asked(ask, r));
}
pub fn generate(inbox: &Arc<Inbox>, req: &GenerateRequest) {
    post(inbox, "/api/generate".into(), req, 10, |r| Msg::Asked(Ask::Generate, r));
}
pub fn cancel(inbox: &Arc<Inbox>, job_id: &str) {
    let id = job_id.to_string();
    post(inbox, format!("/api/jobs/{job_id}/cancel"), serde_json::json!({}), 10, |r| Msg::CancelAsked(id, r));
}
/// Rename and/or save the mix. `what` names it in the error.
pub fn edit_song(inbox: &Arc<Inbox>, id: &str, edit: SongEdit, what: &'static str) {
    let (inbox, path) = (inbox.clone(), format!("/api/songs/{id}"));
    std::thread::spawn(move || if let Err(e) = send::<Song>("PATCH", &path, &serde_json::to_value(edit).unwrap(), 10) {
        inbox.push(Msg::EditFailed(format!("{what} failed: {e}")));
    });
}
pub fn transcribe(inbox: &Arc<Inbox>, song_id: &str, track: &str) {
    post(inbox, format!("/api/songs/{song_id}/transcribe"), TranscribeRequest { track: track.into() }, 10, |r| Msg::Asked(Ask::Transcribe, r));
}
/// Change (Some) or delete (None) a MIDI track.
pub fn change_midi(inbox: &Arc<Inbox>, song_id: &str, id: &str, edit: Option<MidiEdit>) {
    let (inbox, path) = (inbox.clone(), format!("/api/songs/{song_id}/midi/{id}"));
    std::thread::spawn(move || {
        let (method, body) = match edit { Some(e) => ("PATCH", serde_json::to_value(e).unwrap()), None => ("DELETE", serde_json::Value::Null) };
        if let Err(e) = send::<Song>(method, &path, &body, 60) { inbox.push(Msg::EditFailed(format!("changing the MIDI track failed: {e}"))); }
    });
}
pub fn delete_song(inbox: &Arc<Inbox>, id: &str) {
    let (inbox, path) = (inbox.clone(), format!("/api/songs/{id}"));
    std::thread::spawn(move || if let Err(e) = send::<serde_json::Value>("DELETE", &path, &serde_json::Value::Null, 30) {
        inbox.push(Msg::EditFailed(format!("delete failed: {e}")));
    });
}
pub fn retake(inbox: &Arc<Inbox>, song_id: &str, from_secs: f64) {
    post(inbox, format!("/api/songs/{song_id}/retake"), RetakeRequest { from_secs, seed: None }, 10, |r| Msg::Asked(Ask::Retake, r));
}
/// Save the mix, then export it. Export runs synchronously on the server (a few seconds per
/// minute of audio): long timeout.
pub fn export(inbox: &Arc<Inbox>, song_id: &str, mix: SongEdit, req: &ExportRequest) {
    let (inbox, id) = (inbox.clone(), song_id.to_string());
    let (mix, req) = (serde_json::to_value(mix).unwrap(), serde_json::to_value(req).unwrap());
    std::thread::spawn(move || {
        let res = send::<Song>("PATCH", &format!("/api/songs/{id}"), &mix, 10)
            .and_then(|_| send("POST", &format!("/api/songs/{id}/export"), &req, 600));
        inbox.push(Msg::Exported(id, res));
    });
}
/// Slow (up to ~15 s): the server answers once the GPU is free.
pub fn unload(inbox: &Arc<Inbox>) {
    post(inbox, "/api/models/unload".into(), serde_json::json!({}), 60, |r: Result<serde_json::Value, _>| Msg::Notice(match r {
        Ok(_) => "model unloaded".into(),
        Err(e) => format!("unload failed: {e}"),
    }));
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
