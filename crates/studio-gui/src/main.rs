//! studio-gui: Rune desktop client of `studiod`. Prototype: working, not pretty.
//! Mock mode (no server): `STUDIO_GUI_MOCK=<dir with stems/*.wav> studio-gui`.
mod api;
mod audio;
#[macro_use]
mod log;
mod view;
mod waveform;

use api::{Inbox, Msg};
use rune::{AppSpec, LiveText, Live, TextEdit, Tx};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use studio_core::*;
use waveform::Loaded;

pub const LANE_W: f32 = 820.0;
pub const LANE_H: f32 = 64.0;
pub const HEADER_W: f32 = 190.0;
pub const HIDE_BELOW: f32 = 0.05;

pub struct Lane {
    pub name: String,
    pub path: PathBuf,
    pub loaded: Option<Loaded>,
    pub mute: bool,
    pub solo: bool,
    pub vol: f32,
}

#[derive(PartialEq, Clone)]
pub enum Source { None, Project, Preview }

pub struct State {
    pub inbox: Arc<Inbox>,
    pub online: bool,
    pub model_state: Option<ModelState>,
    pub music_models: Vec<ModelInfo>,
    pub model_sel: Option<String>,
    pub model_menu: bool,
    pub generations: Vec<Generation>,
    pub projects: Vec<Project>,
    pub jobs: Vec<Job>,
    pub sel_gen: Option<String>,
    pub project: Option<Project>,
    pub lanes: Vec<Lane>,
    pub load_gen: u64,
    pub caption: TextEdit,
    pub lyrics: TextEdit,
    pub duration: TextEdit,
    pub bpm: TextEdit,
    pub key: TextEdit,
    pub then_import: bool,
    pub audio: Option<audio::Audio>,
    pub audio_err: Option<String>,
    pub source: Source,
    pub playing: bool,
    pub notice: String,
    pub live_playhead: Live<[f32; 2]>,
    pub live_time: LiveText,
    pub mock: bool,
    /// When Generate was last clicked, until the server's job shows up.
    pub sending: Option<std::time::Instant>,
    pub autotest_fired: bool,
}

fn fmt_time(a: f64, b: f64) -> String {
    let f = |x: f64| format!("{:02}:{:02}", (x / 60.0) as u32, (x % 60.0) as u32);
    format!("{} / {}", f(a), f(b))
}

impl State {
    fn new() -> State {
        let mut s = State {
            inbox: Arc::new(Inbox::default()),
            online: false, model_state: None, music_models: vec![], model_sel: None, model_menu: false,
            generations: vec![], projects: vec![], jobs: vec![], sel_gen: None, project: None, lanes: vec![],
            load_gen: 0,
            caption: TextEdit::new(""), lyrics: TextEdit::new(""), duration: TextEdit::new(""),
            bpm: TextEdit::new(""), key: TextEdit::new(""),
            then_import: false, audio: None, audio_err: None, source: Source::None, playing: false,
            notice: String::new(),
            live_playhead: Live::new([HEADER_W, 0.0]), live_time: LiveText::new("00:00 / 00:00"),
            mock: false,
            sending: None,
            autotest_fired: false,
        };
        if let Ok(dir) = std::env::var("STUDIO_GUI_MOCK") { s.load_mock(Path::new(&dir)); }
        s
    }

    /// Fake project from `<dir>/stems/*.wav` (+ fake library entries), loaded synchronously.
    fn load_mock(&mut self, dir: &Path) {
        self.mock = true;
        self.online = true;
        self.model_state = Some(ModelState::Ready);
        let mut tracks = vec![];
        for n in STEMS {
            let p = dir.join("stems").join(format!("{n}.wav"));
            if p.exists() { tracks.push(Track { name: n.into(), path: p, peak: 1.0 }); }
        }
        let dur = tracks.first().and_then(|t| hound::WavReader::open(&t.path).ok())
            .map(|r| r.duration() as f64 / r.spec().sample_rate as f64).unwrap_or(0.0);
        let p = Project { id: "mock".into(), title: "Mock project".into(), origin: "mock".into(),
            source: dir.join("source.wav"), tracks, duration_secs: dur, created_at: 0 };
        self.projects = vec![p.clone()];
        self.music_models = vec![
            ModelInfo { id: "ace-flash".into(), name: "ACE-Step Flash".into(), available: true, loaded: true },
            ModelInfo { id: "other".into(), name: "Other model (not installed)".into(), available: false, loaded: false },
        ];
        self.model_sel = Some("ace-flash".into());
        self.generations = vec![Generation {
            id: "g1".into(), title: "Dark synthwave, 120 bpm".into(),
            request: GenerateRequest::default(), model: "ace-flash".into(), seed: None,
            plan: serde_json::Value::Null, duration_secs: 182.0, audio: dir.join("source.wav"), created_at: 0,
        }];
        self.jobs = vec![
            Job { id: "j1".into(), spec: JobSpec::Generate(GenerateRequest::default()), status: JobStatus::Running,
                stage: "music tokens".into(), progress: Some(0.42), error: None, result: None, created_at: 0 },
            Job { id: "j2".into(), spec: JobSpec::Import(ImportRequest { source: ImportSource::Generation("g1".into()) }),
                status: JobStatus::Failed, stage: "separating".into(), progress: None,
                error: Some("out of memory".into()), result: None, created_at: 0 },
        ];
        self.caption = TextEdit::new("dark synthwave with arpeggios");
        // Long lyrics: the box must cap its height and scroll, not push the page.
        self.lyrics = TextEdit::new("[Verse 1]\nLanterns in the harbor, salt upon the wind\nEvery boat is sleeping, every door is pinned\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Verse 2]\nFootsteps on the cobbles, echoes in the square\nSomeone hums a melody that hangs upon the air\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Bridge]\nAnd if the morning never comes\nWe will sing until it does\n[Outro]\nHold the light\n[Verse 1]\nLanterns in the harbor, salt upon the wind\nEvery boat is sleeping, every door is pinned\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Verse 2]\nFootsteps on the cobbles, echoes in the square\nSomeone hums a melody that hangs upon the air\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Bridge]\nAnd if the morning never comes\nWe will sing until it does\n[Outro]\nHold the light");
        self.open_project(p);
        // synchronous load for headless snapshots
        for i in 0..self.lanes.len() {
            let r = waveform::load(&self.lanes[i].path, LANE_W as usize);
            self.set_loaded(self.load_gen, i, r);
        }
        self.lanes.retain(|l| l.loaded.as_ref().is_some_and(|ld| {
            ld.data.iter().fold(0f32, |m, x| m.max(x.abs())) >= HIDE_BELOW
        }));
    }

    pub fn open_project(&mut self, p: Project) {
        self.load_gen += 1;
        self.source = Source::None;
        self.playing = false;
        if let Some(a) = &self.audio { a.stop(); }
        self.lanes = p.tracks.iter().filter(|t| t.peak >= HIDE_BELOW).map(|t| Lane {
            name: t.name.clone(), path: t.path.clone(), loaded: None, mute: false, solo: false, vol: 1.0,
        }).collect();
        if !self.mock {
            for (i, l) in self.lanes.iter().enumerate() {
                let (g, path, inbox) = (self.load_gen, l.path.clone(), self.inbox.clone());
                std::thread::spawn(move || inbox.push(Msg::TrackLoaded(g, i, waveform::load(&path, LANE_W as usize))));
            }
        }
        self.project = Some(p);
    }

    fn set_loaded(&mut self, gen_: u64, i: usize, r: Result<Loaded, String>) {
        if gen_ != self.load_gen { return; }
        match r {
            Ok(ld) => if let Some(l) = self.lanes.get_mut(i) { l.loaded = Some(ld); },
            Err(e) => self.notice = format!("load failed: {e}"),
        }
    }

    pub fn ensure_audio(&mut self) -> Option<audio::Audio> {
        if self.audio.is_none() {
            match audio::Audio::start() {
                Ok(a) => self.audio = Some(a),
                Err(e) => { self.audio_err = Some(e.clone()); self.notice = format!("audio: {e}"); }
            }
        }
        self.audio.clone()
    }

    pub fn apply_gains(&self) {
        let Some(a) = &self.audio else { return };
        let any_solo = self.lanes.iter().any(|l| l.solo);
        for (i, l) in self.lanes.iter().enumerate() {
            let audible = if any_solo { l.solo } else { !l.mute };
            a.set_gain(i, if audible { l.vol } else { 0.0 });
        }
    }

    fn sync_mixer(&mut self) -> bool {
        if self.source == Source::Project { return true; }
        if self.lanes.is_empty() || self.lanes.iter().any(|l| l.loaded.is_none()) { return false; }
        let Some(a) = self.ensure_audio() else { return false };
        a.set_tracks(self.lanes.iter().map(|l| l.loaded.as_ref().unwrap().data.clone()).collect());
        self.source = Source::Project;
        self.apply_gains();
        true
    }

    pub fn toggle_play(&mut self) {
        if self.playing { if let Some(a) = &self.audio { a.pause(); } self.playing = false; return; }
        if self.sync_mixer() || self.source == Source::Preview {
            if let Some(a) = self.ensure_audio() { a.play(); self.playing = true; }
        } else if self.lanes.is_empty() { self.notice = "open a project first".into(); }
        else { self.notice = "tracks still loading…".into(); }
    }

    pub fn stop(&mut self) { self.playing = false; if let Some(a) = &self.audio { a.stop(); } }

    pub fn seek(&mut self, frac: f32) {
        if self.source == Source::None { self.sync_mixer(); }
        if let Some(a) = &self.audio { let len = a.sh.len_secs(); a.seek_secs(len * frac as f64); }
    }

    pub fn preview(&mut self, g: &Generation) {
        let (path, inbox) = (g.audio.clone(), self.inbox.clone());
        self.notice = format!("loading preview of {}…", g.title);
        std::thread::spawn(move || inbox.push(Msg::Preview(waveform::load(&path, 2))));
    }

    pub fn generate(&mut self) {
        let t = |e: &TextEdit| e.text.trim().to_string();
        let opt = |e: &TextEdit| Some(t(e)).filter(|x| !x.is_empty());
        if !self.online { self.notice = "server offline: start studiod".into(); log!("generate clicked while offline"); return; }
        if t(&self.caption).is_empty() { self.notice = "caption is empty: describe the music first".into(); log!("generate clicked with empty caption"); return; }
        let req = GenerateRequest {
            caption: t(&self.caption), lyrics: opt(&self.lyrics),
            duration: opt(&self.duration).and_then(|x| x.parse().ok()),
            bpm: opt(&self.bpm).and_then(|x| x.parse().ok()),
            keyscale: opt(&self.key), then_import: self.then_import,
            model: self.model_sel.clone(), ..Default::default()
        };
        log!("generate clicked: caption={:?} lyrics={} chars duration={:?} bpm={:?} key={:?} model={:?} then_import={}",
            req.caption, req.lyrics.as_deref().map_or(0, str::len), req.duration, req.bpm, req.keyscale, req.model, req.then_import);
        self.sending = Some(std::time::Instant::now());
        self.notice = "sending to server…".into();
        api::generate(&self.inbox, &req);
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Online(o) => { if o != self.online { log!("server {}", if o { "online" } else { "offline" }); } self.online = o; }
            Msg::Tick => {}
            Msg::Generations(v) => { log!("loaded {} generations", v.len()); self.generations = v }
            Msg::Projects(v) => { log!("loaded {} projects", v.len()); self.projects = v }
            Msg::Jobs(v) => self.jobs = v,
            Msg::MusicModels(v) => {
                if self.model_sel.as_ref().is_none_or(|id| !v.iter().any(|m| &m.id == id && m.available)) {
                    self.model_sel = v.iter().find(|m| m.available).map(|m| m.id.clone());
                }
                self.music_models = v;
                // Test hook: fill the form and press Generate exactly like the button does.
                if std::env::var_os("STUDIO_GUI_AUTOTEST").is_some() && !self.autotest_fired && self.online {
                    self.autotest_fired = true;
                    self.caption = TextEdit::new("cozy acoustic folk for a harbor village level");
                    self.lyrics = TextEdit::new("[Verse 1]\nLanterns in the harbor, salt upon the wind\nEvery boat is sleeping, every door is pinned\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Verse 2]\nFootsteps on the cobbles, echoes in the square\nSomeone hums a melody that hangs upon the air\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Bridge]\nAnd if the morning never comes\nWe will sing until it does\n[Outro]\nHold the light");
                    self.duration = TextEdit::new("30");
                    log!("autotest: pressing Generate");
                    self.generate();
                }
            }
            Msg::Models(st) => self.model_state = Some(st),
            Msg::Notice(n) => { log!("notice: {n}"); if n.contains("failed") { self.sending = None; } self.notice = n }
            Msg::Event(e) => match e {
                Event::Job(j) => {
                    self.sending = None;
                    match self.jobs.iter_mut().find(|x| x.id == j.id) {
                        Some(x) => {
                            if x.status != j.status || x.stage != j.stage {
                                log!("job {} {:?} stage={} error={:?}", j.id, j.status, j.stage, j.error);
                            }
                            *x = j
                        }
                        None => { log!("job {} new {:?}", j.id, j.status); self.jobs.insert(0, j) }
                    }
                }
                Event::GenerationAdded(g) => {
                    log!("generation added: {} {:?}", g.id, g.title);
                    if !self.generations.iter().any(|x| x.id == g.id) { self.generations.insert(0, g) }
                }
                Event::ProjectAdded(p) => {
                    log!("project added: {} {:?}", p.id, p.title);
                    if !self.projects.iter().any(|x| x.id == p.id) { self.projects.insert(0, p) }
                }
                Event::Models { state } => { log!("model state: {state:?}"); self.model_state = Some(state) }
            },
            Msg::TrackLoaded(g, i, r) => self.set_loaded(g, i, r),
            Msg::Preview(r) => match r {
                Ok(ld) => if let Some(a) = self.ensure_audio() {
                    a.set_tracks(vec![ld.data]);
                    a.set_gain(0, 1.0);
                    self.source = Source::Preview;
                    a.play();
                    self.playing = true;
                    self.notice = "previewing".into();
                },
                Err(e) => self.notice = format!("preview failed: {e}"),
            },
            Msg::Ended => self.playing = false,
        }
    }
}

fn setup(s: &mut State, waker: rune::Waker) {
    s.inbox.set_waker(waker);
    // Headless renders (--snap/--tree/--script) must not open the sound card or run timers.
    let headless = std::env::args().any(|a| matches!(a.as_str(), "--snap" | "--tree" | "--script"));
    if headless {
        log!("headless render: audio and timers off");
        if !s.mock { api::spawn_net(s.inbox.clone()); }
        return;
    }
    if s.ensure_audio().is_some() { s.apply_gains(); }
    if std::env::var_os("STUDIO_GUI_AUTOPLAY").is_some() { s.toggle_play(); }
    if !s.mock {
        api::spawn_net(s.inbox.clone());
        // 1 Hz redraw so elapsed times keep moving during long silent stages (model loading).
        let inbox = s.inbox.clone();
        std::thread::spawn(move || loop { std::thread::sleep(std::time::Duration::from_secs(1)); inbox.push(Msg::Tick); });
    }
    // ~60 fps playhead / clock driver, reading the audio thread's atomic position.
    let (ph, lt, inbox, sh) = (s.live_playhead.clone(), s.live_time.clone(), s.inbox.clone(), s.audio.as_ref().map(|a| a.sh.clone()));
    let Some(sh) = sh else { return };
    std::thread::spawn(move || {
        let (mut last, mut was_playing) = (f64::NAN, false);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(16));
            let pos = sh.pos_secs();
            let playing = sh.playing.load(std::sync::atomic::Ordering::Relaxed);
            if pos != last {
                last = pos;
                let len = sh.len_secs().max(1e-6);
                ph.set([HEADER_W + (pos / len) as f32 * LANE_W, 0.0]);
                lt.set(fmt_time(pos, len));
                if std::env::var_os("STUDIO_GUI_LOG").is_some() && playing { eprintln!("[playhead] {pos:.2}s"); }
            }
            if was_playing && !playing { inbox.push(Msg::Ended); }
            was_playing = playing;
        }
    });
}

fn poll(s: &mut State, _t: f64, _tx: &mut Tx) -> bool {
    let msgs = s.inbox.drain();
    let changed = !msgs.is_empty();
    for m in msgs { s.handle(m); }
    changed
}

fn main() {
    log::init();
    std::panic::set_hook(Box::new(|p| log!("PANIC: {p}")));
    rune::run(AppSpec::<State> {
        setup: Some(setup),
        poll: Some(poll),
        min_size: Some((1000.0, 640.0)),
        ..AppSpec::new("Studio", (1400.0, 900.0), State::new, view::view)
    });
}
