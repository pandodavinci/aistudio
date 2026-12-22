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
    /// The server has the mix we sent for this song, or refused it.
    MixSaved(String, Result<(), String>),
    /// Renaming or deleting did not work ("rename failed: …"). Success comes as an event.
    EditFailed(String),
    /// Time to save what the editor changed.
    SaveEditor,
    /// The server has the editor's changes of this track, or refused them.
    EditorSaved(String, Result<(), String>),
    /// The song with the MIDI track we asked for (the last one).
    MidiAdded(Song),
    /// Playback left the part the editor shows.
    TurnPage,
    /// The samples there are for the drum machine.
    Samples(Vec<String>),
    /// A sample was made for this piece of the edited kit.
    SampleMade(&'static str, String),
    /// Whether the server can play General MIDI programs.
    Soundfont(bool),
    /// The server knows what we show.
    ViewSent,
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
    let short = |s: String| if s.len() > 600 { format!("{}… ({} bytes)", s.chars().take(600).collect::<String>(), s.len()) } else { s };
    crate::log!("{method} {path} {}", short(body.to_string()));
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
            crate::log!("{method} {path} -> {status} {}", short(text.clone()));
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
/// Save the mix. Always answers with `MixSaved`: the next save waits for it.
pub fn save_mix(inbox: &Arc<Inbox>, id: &str, edit: SongEdit) {
    let (inbox, id) = (inbox.clone(), id.to_string());
    std::thread::spawn(move || {
        let res = send::<Song>("PATCH", &format!("/api/songs/{id}"), &serde_json::to_value(edit).unwrap(), 10);
        inbox.push(Msg::MixSaved(id, res.map(|_| ())));
    });
}
/// Rename, or change something else that is not the mix. `what` names it in the error.
pub fn edit_song(inbox: &Arc<Inbox>, id: &str, edit: SongEdit, what: &'static str) {
    let (inbox, path) = (inbox.clone(), format!("/api/songs/{id}"));
    std::thread::spawn(move || if let Err(e) = send::<Song>("PATCH", &path, &serde_json::to_value(edit).unwrap(), 10) {
        inbox.push(Msg::EditFailed(format!("{what} failed: {e}")));
    });
}
pub fn transcribe(inbox: &Arc<Inbox>, song_id: &str, track: &str) {
    post(inbox, format!("/api/songs/{song_id}/transcribe"), TranscribeRequest { track: track.into() }, 10, |r| Msg::Asked(Ask::Transcribe, r));
}
pub fn save_midi(inbox: &Arc<Inbox>, song_id: &str, track: &str, edit: MidiEdit) {
    let (inbox, track, path) = (inbox.clone(), track.to_string(), format!("/api/songs/{song_id}/midi/{track}"));
    std::thread::spawn(move || {
        let res = send::<Song>("PATCH", &path, &serde_json::to_value(edit).unwrap(), 60);
        inbox.push(Msg::EditorSaved(track, res.map(|_| ())));
    });
}
pub fn add_midi(inbox: &Arc<Inbox>, song_id: &str, edit: MidiEdit) {
    post(inbox, format!("/api/songs/{song_id}/midi"), edit, 60, |r| match r {
        Ok(song) => Msg::MidiAdded(song),
        Err(e) => Msg::EditFailed(format!("adding the track failed: {e}")),
    });
}
pub fn delete_midi(inbox: &Arc<Inbox>, song_id: &str, track: &str) {
    let (inbox, path) = (inbox.clone(), format!("/api/songs/{song_id}/midi/{track}"));
    std::thread::spawn(move || if let Err(e) = send::<Song>("DELETE", &path, &serde_json::Value::Null, 10) {
        inbox.push(Msg::EditFailed(format!("deleting the track failed: {e}")));
    });
}
/// Tell the server what the app shows, for agents. Not logged: it happens all the time.
pub fn send_view(inbox: &Arc<Inbox>, view: View) {
    let inbox = inbox.clone();
    std::thread::spawn(move || {
        let _ = agent(5).put(format!("{}/api/view", base())).send_json(&view);
        inbox.push(Msg::ViewSent);
    });
}
/// Undo (or redo) the last change an agent made.
pub fn undo_agent(inbox: &Arc<Inbox>, redo: bool) {
    let inbox = inbox.clone();
    std::thread::spawn(move || {
        let path = if redo { "/api/agent/redo" } else { "/api/agent/undo" };
        if let Err(e) = send::<AgentChange>("POST", path, &serde_json::json!({}), 60) { inbox.push(Msg::EditFailed(format!("undo failed: {e}"))); }
    });
}
/// A new song from parts of this one.
pub fn arrange(inbox: &Arc<Inbox>, song_id: &str, req: ArrangeRequest) {
    post(inbox, format!("/api/songs/{song_id}/arrange"), req, 120, |r: Result<Song, String>| match r {
        Ok(s) => Msg::Notice(format!("made {}", s.title)),
        Err(e) => Msg::EditFailed(format!("rearranging failed: {e}")),
    });
}
/// Make a sample and use it for a drum piece.
pub fn add_sample(inbox: &Arc<Inbox>, new: NewSample, piece: &'static str) {
    post(inbox, "/api/samples".into(), new, 60, move |r: Result<serde_json::Value, String>| match r {
        Ok(v) => Msg::SampleMade(piece, v["name"].as_str().unwrap_or_default().to_string()),
        Err(e) => Msg::EditFailed(format!("adding the sample failed: {e}")),
    });
}
pub fn export_game(inbox: &Arc<Inbox>, song_id: &str, req: GameExport) {
    let id = song_id.to_string();
    post(inbox, format!("/api/songs/{song_id}/game"), req, 600, |r| Msg::Exported(id, r));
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
/// Export the song as the server has it. Runs synchronously there (a few seconds per minute of audio):
/// long timeout.
pub fn export(inbox: &Arc<Inbox>, song_id: &str, req: ExportRequest) {
    let id = song_id.to_string();
    post(inbox, format!("/api/songs/{song_id}/export"), req, 600, |r| Msg::Exported(id, r));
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
    if let Ok(v) = get::<Vec<String>>("/api/samples") { inbox.push(Msg::Samples(v)); }
    if let Ok(v) = get::<Vec<Job>>("/api/jobs") { inbox.push(Msg::Jobs(v)); }
    if let Ok(v) = get::<Vec<ModelInfo>>("/api/music-models") { inbox.push(Msg::MusicModels(v)); }
    if let Ok(v) = get::<serde_json::Value>("/api/models") {
        if let Some(st) = v.get("state").and_then(|s| serde_json::from_value(s.clone()).ok()) { inbox.push(Msg::Models(st)); }
    }
}

/// Start the server that lies next to the app, unless there is none. It stops when the app closes.
fn start_server() {
    let name = if cfg!(windows) { "studiod.exe" } else { "studiod" };
    let Some(path) = std::env::current_exe().ok().map(|e| e.with_file_name(name)).filter(|p| p.is_file()) else { return };
    let mut cmd = std::process::Command::new(&path);
    cmd.arg("--with-app").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0200); // no window, own group
    match cmd.spawn() {
        Ok(mut child) => {
            crate::log!("started {} (pid {})", path.display(), child.id());
            std::thread::spawn(move || child.wait());
        }
        Err(e) => crate::log!("could not start {}: {e}", path.display()),
    }
}

/// Health check + WebSocket events; reconnects quietly forever. `start`: start a server if none runs.
pub fn spawn_net(inbox: Arc<Inbox>, mut start: bool) {
    std::thread::spawn(move || loop {
        if let Ok(health) = get::<serde_json::Value>("/api/health") {
            inbox.push(Msg::Online(true));
            inbox.push(Msg::Soundfont(health["soundfont"] == true));
            refresh(&inbox);
            let ws = tungstenite::connect(format!("ws://{}/api/events?app=1", &base()[7..]));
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
            // Once: a server that stops later was stopped by someone.
            if std::mem::take(&mut start) {
                start_server();
                std::thread::sleep(Duration::from_millis(400));
                continue;
            }
        }
        std::thread::sleep(Duration::from_millis(if start { 200 } else { 1500 }));
    });
}
