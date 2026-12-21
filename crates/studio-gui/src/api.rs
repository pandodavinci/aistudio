//! Client of studiod: blocking ureq calls in background threads, results land in the `Inbox`.
use crate::waveform::Loaded;
use studio_core::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const BASE: &str = "http://127.0.0.1:7777";

pub enum Msg {
    Online(bool),
    Generations(Vec<Generation>),
    Projects(Vec<Project>),
    Jobs(Vec<Job>),
    MusicModels(Vec<ModelInfo>),
    Models(ModelState),
    Event(Event),
    Notice(String),
    /// (load generation, track index, data)
    TrackLoaded(u64, usize, Result<Loaded, String>),
    Preview(Result<Loaded, String>),
    Ended,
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
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).build().into()
}

fn get<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    agent().get(format!("{BASE}{path}")).call().map_err(|e| e.to_string())?
        .body_mut().read_json::<T>().map_err(|e| e.to_string())
}

/// Fire-and-forget POST; reports failures as a notice.
pub fn post(inbox: &Arc<Inbox>, path: &'static str, body: serde_json::Value, what: &'static str) {
    let inbox = inbox.clone();
    std::thread::spawn(move || {
        match agent().post(format!("{BASE}{path}")).send_json(&body) {
            Ok(_) => inbox.push(Msg::Notice(format!("{what}: ok"))),
            Err(e) => inbox.push(Msg::Notice(format!("{what} failed: {e}"))),
        }
    });
}

pub fn import_path(inbox: &Arc<Inbox>, p: &std::path::Path) {
    let body = serde_json::to_value(ImportRequest { source: ImportSource::Path(p.to_path_buf()) }).unwrap();
    post(inbox, "/api/import", body, "import");
}
pub fn import_generation(inbox: &Arc<Inbox>, id: &str) {
    let body = serde_json::to_value(ImportRequest { source: ImportSource::Generation(id.into()) }).unwrap();
    post(inbox, "/api/import", body, "import");
}
pub fn generate(inbox: &Arc<Inbox>, req: &GenerateRequest) {
    post(inbox, "/api/generate", serde_json::to_value(req).unwrap(), "generate");
}
pub fn unload(inbox: &Arc<Inbox>) { post(inbox, "/api/models/unload", serde_json::json!({}), "unload"); }

fn refresh(inbox: &Inbox) {
    if let Ok(v) = get::<Vec<Generation>>("/api/generations") { inbox.push(Msg::Generations(v)); }
    if let Ok(v) = get::<Vec<Project>>("/api/projects") { inbox.push(Msg::Projects(v)); }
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
            if let Ok((mut ws, _)) = tungstenite::connect(format!("ws://{}/api/events", &BASE[7..])) {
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
