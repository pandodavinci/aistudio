//! studio-gui: Rune desktop client of `studiod`. One Songs list; a song has a full-mix waveform
//! and an optional layer of tracks (stems) that appears once it is split.
//! Mock mode (no server): `STUDIO_GUI_MOCK=<dir with source.wav + stems/*.wav> studio-gui`.
mod api;
mod audio;
#[macro_use]
mod log;
mod sections;
mod editor;
mod curves;
mod effects;
mod view;
mod waveform;

use api::{Ask, Inbox, Msg};
use rune::{AppSpec, Key, KeyEvent, LiveShape, LineCap, LiveText, Shape, TextEdit, Tx};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use studio_core::*;
use waveform::Loaded;

pub const LANE_H: f32 = 64.0;
pub const HEADER_W: f32 = 190.0;
/// Sounds offered for MIDI tracks (General MIDI program, name). Agents can use all 128.
pub const INSTRUMENTS: [(u8, &str); 14] = [
    (0, "piano"), (4, "e-piano"), (16, "organ"), (25, "guitar"), (27, "e-guitar"), (33, "bass"), (38, "synth bass"),
    (48, "strings"), (54, "voice"), (61, "brass"), (73, "flute"), (80, "lead"), (89, "pad"), (11, "vibes"),
];
pub const HIDE_BELOW: f32 = 0.05;
/// Width of the view box of the playhead / progress shapes (they stretch to the element).
pub const VB_W: f32 = 1000.0;
pub const VB_H: f32 = 10.0;

pub struct Lane {
    pub name: String,
    pub path: PathBuf,
    pub loaded: Option<Loaded>,
    pub mix: TrackMix,
    /// Id of the MIDI track this lane plays; None = audio.
    pub midi: Option<String>,
    /// Peak below HIDE_BELOW: hidden unless "show silent tracks" is on.
    pub silent: bool,
}

/// Curves by track and parameter.
type Curves = BTreeSet<(String, String)>;

pub enum Export { Song(ExportRequest), Game(GameExport) }

/// What the mixer currently holds.
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Mix { None, Full, Stems }

#[derive(PartialEq, Clone, Copy)]
enum Autotest { Off, Generate, Split, Play, Export }

pub struct State {
    pub inbox: Arc<Inbox>,
    pub online: bool,
    pub model_state: Option<ModelState>,
    pub music_models: Vec<ModelInfo>,
    pub model_sel: Option<String>,
    pub model_menu: bool,
    pub songs: Vec<Song>,
    pub jobs: Vec<Job>,
    pub sel: Option<String>,
    pub full: Option<Loaded>,
    pub lanes: Vec<Lane>,
    pub show_silent: bool,
    /// Play the untouched song.audio instead of the stems.
    pub original: bool,
    pub mix: Mix,
    /// The mixer does not hold the current lanes yet.
    lanes_changed: bool,
    pub play_when_ready: bool,
    pub load_gen: u64,
    pub lane_gen: u64,
    pub caption: TextEdit,
    pub lyrics: TextEdit,
    pub duration: TextEdit,
    pub bpm: TextEdit,
    pub key: TextEdit,
    pub then_split: bool,
    pub import_path: TextEdit,
    pub import_split: bool,
    pub audio: Option<audio::Audio>,
    pub audio_err: Option<String>,
    pub playing: bool,
    pub notice: String,
    pub live_playhead: LiveShape,
    pub live_progress: LiveShape,
    pub live_time: LiveText,
    pub editor: Option<editor::Editor>,
    /// Editors that were closed with changes the server does not have yet.
    closing: Vec<editor::Editor>,
    pub live_editor: LiveShape,
    /// The track whose effects are open.
    pub fx_open: Option<String>,
    /// The curve being drawn: track and parameter.
    pub curve_open: Option<(String, String)>,
    curve_grab: Option<usize>,
    /// The section that is selected (its place in the list).
    pub section: Option<usize>,
    /// The new order being put together: places in the list of sections.
    pub arrange: Option<Vec<usize>>,
    /// The part of the new order that the buttons act on.
    pub arrange_at: usize,
    /// The game layers panel, and the level that is heard.
    pub game_open: bool,
    pub game_level: Option<u8>,
    /// Hear that track without them, to compare.
    pub fx_bypass: bool,
    /// Seconds from and to that the editor shows (f64 bits), for the playhead thread.
    editor_view: Arc<[std::sync::atomic::AtomicU64; 2]>,
    editor_save_due: bool,
    pub soundfont: bool,
    /// Samples for the drum machine.
    pub samples: Vec<String>,
    /// The last change an agent made, shown with an Undo button.
    pub agent: Option<AgentChange>,
    /// Where to start once the song is loaded.
    start_at: Option<f64>,
    /// What the server was last told we show, and when; one message at a time.
    view_sent: (View, Option<Instant>),
    view_sending: bool,
    pub mock: bool,
    /// When Generate was last clicked, until the server answers.
    pub sending: Option<Instant>,
    /// The job of our last Generate click. Not an agent's: those don't block the button.
    pub my_generate: Option<String>,
    /// Song whose Split was clicked, until the server answers.
    pub split_sending: Option<(String, Instant)>,
    /// Jobs whose Cancel was clicked: they take a few seconds to stop.
    pub cancelling: Vec<String>,
    /// Songs whose mix changed since it was last sent, and which of their curves.
    mix_unsaved: BTreeMap<String, Curves>,
    /// What is being saved: one song at a time, so that saves arrive in order.
    mix_saving: Option<(String, Curves)>,
    mix_save_due: bool,
    /// Asked for, and waiting until the server has every change.
    export_waiting: Option<(String, Export)>,
    /// The title being typed, while renaming.
    pub title_edit: TextEdit,
    pub renaming: bool,
    /// Delete was clicked once: ask.
    pub confirm_delete: bool,
    /// The part that repeats, in seconds.
    pub loop_range: Option<(f64, f64)>,
    /// Loop ends stick to beats.
    pub snap: bool,
    /// Export lined up for a DAW.
    pub export_daw: bool,
    /// Export only the loop.
    pub export_loop: bool,
    pub export_open: bool,
    pub export_format: ExportFormat,
    pub export_mix: bool,
    /// Track names left out of the export (default: every track is in).
    pub export_skip: Vec<String>,
    pub export_dir: TextEdit,
    pub export_busy: bool,
    /// Last export outcome: Ok((file count, folder)) or the error.
    pub export_msg: Option<Result<(usize, PathBuf), String>>,
    /// What is odd about the last export.
    pub export_note: String,
    last_seek_log: Option<Instant>,
    autotest: Autotest,
    autotest_fired: bool,
}

/// `~/Music/Studio` (Windows: the user's Music folder\Studio).
fn default_export_dir() -> PathBuf {
    let base = directories::UserDirs::new()
        .and_then(|u| u.audio_dir().map(Path::to_path_buf).or_else(|| Some(u.home_dir().join("Music"))))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Studio")
}

/// A typed `~/x` means the home folder.
fn expand_home(p: &str) -> String {
    match (p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")), directories::UserDirs::new()) {
        (Some(rest), Some(u)) => u.home_dir().join(rest).display().to_string(),
        _ => p.to_string(),
    }
}

pub fn mm(secs: f64) -> String { format!("{}:{:02}", (secs / 60.0) as u32, (secs % 60.0) as u32) }

fn playhead_shape(frac: f32) -> Shape {
    let x = frac.clamp(0.0, 1.0) * VB_W;
    Shape::new().line([x, 0.0], [x, VB_H], 2.0, LineCap::Butt, rune::Color::WHITE.alpha(0.9)).view_box(VB_W, VB_H)
}
fn progress_shape(frac: f32) -> Shape {
    let x = (frac.clamp(0.0, 1.0) * VB_W).max(0.5);
    Shape::new().fill(vec![[0.0, 0.0], [x, 0.0], [x, VB_H], [0.0, VB_H]], rune::tok::accent(0, true)).view_box(VB_W, VB_H)
}

impl State {
    fn new() -> State {
        let autotest = match std::env::var("STUDIO_GUI_AUTOTEST").ok().as_deref() {
            None | Some("") | Some("0") => Autotest::Off,
            Some("split") => Autotest::Split,
            Some("play") => Autotest::Play,
            Some("export") => Autotest::Export,
            Some(_) => Autotest::Generate,
        };
        let mut s = State {
            inbox: Arc::new(Inbox::default()),
            online: false, model_state: None, music_models: vec![], model_sel: None, model_menu: false,
            songs: vec![], jobs: vec![], sel: None, full: None, lanes: vec![], show_silent: false,
            original: false, mix: Mix::None, lanes_changed: false, play_when_ready: false, load_gen: 0, lane_gen: 0,
            caption: TextEdit::new(""), lyrics: TextEdit::new(""), duration: TextEdit::new(""),
            bpm: TextEdit::new(""), key: TextEdit::new(""),
            then_split: false, import_path: TextEdit::new(""), import_split: true,
            audio: None, audio_err: None, playing: false,
            notice: String::new(),
            live_playhead: LiveShape::new(playhead_shape(0.0)), live_progress: LiveShape::new(progress_shape(0.0)),
            live_time: LiveText::new("0:00"),
            section: None, arrange: None, arrange_at: 0, game_open: false, game_level: None, fx_open: None, curve_open: None, curve_grab: None, fx_bypass: false, editor: None, closing: vec![], live_editor: LiveShape::new(editor::head_shape(-1.0)), editor_view: Default::default(), editor_save_due: false, soundfont: false, samples: vec![],
            agent: None, start_at: None, view_sent: (View::default(), None), view_sending: false,
            mock: false,
            sending: None, my_generate: None, split_sending: None, last_seek_log: None, export_note: String::new(),
            cancelling: vec![], mix_unsaved: Default::default(), mix_saving: None, mix_save_due: false, export_waiting: None, title_edit: TextEdit::new(""), renaming: false, confirm_delete: false, loop_range: None, snap: true, export_loop: false, export_daw: false, export_open: false, export_format: ExportFormat::Flac, export_mix: true, export_skip: vec![],
            export_dir: TextEdit::new(default_export_dir().display().to_string()), export_busy: false, export_msg: None,
            autotest, autotest_fired: false,
        };
        if let Ok(dir) = std::env::var("STUDIO_GUI_MOCK") { s.load_mock(Path::new(&dir)); }
        s
    }

    /// Two fake songs from `<dir>/source.wav` + `<dir>/stems/*.wav` (one split, one not).
    fn load_mock(&mut self, dir: &Path) {
        self.mock = true;
        self.online = true;
        self.model_state = Some(ModelState::Ready);
        let src = dir.join("source.wav");
        let dur = hound::WavReader::open(&src).ok().map(|r| r.duration() as f64 / r.spec().sample_rate as f64).unwrap_or(0.0);
        let mut tracks = vec![];
        for n in STEMS {
            let p = dir.join("stems").join(format!("{n}.wav"));
            if let Ok(ld) = waveform::load(&p, 64) {
                let peak = ld.data.iter().fold(0f32, |m, x| m.max((*x as f32 / 32768.0).abs()));
                tracks.push(Track { name: n.into(), path: p, peak, mix: Default::default() });
            }
        }
        let gen_src = |t: &str| SongSource::Generated {
            request: GenerateRequest { caption: t.into(), ..Default::default() },
            model: "ace-flash".into(), seed: None, plan: serde_json::Value::Null, retake_of: None };
        // Notes to look at; their sound is the bass stem.
        let notes = (0..200).map(|i| Note { start: i as f64 * 2.0, duration: 1.5, pitch: 48 + (i * 7 % 24) as u8, velocity: 60 + (i % 60) as u8 }).collect();
        let mock_midi = vec![MidiTrack { id: "mm".into(), name: "synth lead".into(), program: 80, drums: false, synth: None, kit: None, notes, path: dir.join("stems").join("bass.wav"), mix: Default::default() },
            MidiTrack { id: "md".into(), name: "beat".into(), program: 0, drums: true, synth: None, kit: DrumKit::preset("808"),
                notes: (0..64).flat_map(|i| {
                    let hit = move |pitch, velocity| Note { start: i as f64 * 0.25, duration: 0.25, pitch, velocity };
                    [(i % 8 == 0).then(|| hit(36, 110)), (i % 8 == 4).then(|| hit(38, 100)), (i % 2 == 0).then(|| hit(42, if i % 4 == 0 { 110 } else { 55 })), (i % 32 == 30).then(|| hit(46, 90))]
                }).flatten().collect(),
                path: dir.join("stems").join("drums.wav"), mix: Default::default() }];
        self.songs = vec![
            Song { id: "m1".into(), title: "Dark synthwave, 120 bpm".into(), source: gen_src("dark synthwave"),
                audio: src.clone(), duration_secs: dur, tracks, midi: mock_midi, audio_mix: Default::default(), master: Default::default(), automation: vec![], sections: vec![], sections_by_hand: false, game: None, beats: Some(Beats { bpm: 120.0, first: 0.5, per_bar: 4 }), beats_measured: true, beats_by_hand: false, can_retake: true, created_at: 2 },
            Song { id: "m2".into(), title: "Lo-fi rain".into(), source: SongSource::Imported { file_name: "rain.flac".into() },
                audio: src, duration_secs: dur, tracks: vec![], midi: vec![], audio_mix: Default::default(), master: Default::default(), automation: vec![], sections: vec![], sections_by_hand: false, game: None, beats: None, beats_measured: true, beats_by_hand: false, can_retake: false, created_at: 1 },
        ];
        let bars = (dur / 2.0) as i64;
        let names = ["Intro", "Verse 1", "Chorus 1", "Verse 2", "Chorus 2", "Outro"];
        let each = (bars / names.len() as i64).max(1);
        self.songs[0].sections = names.iter().enumerate().map(|(i, n)| Section { name: n.to_string(), bar: i as i64 * each, bars: if i == 5 { bars - 5 * each } else { each } }).collect();
        self.music_models = vec![
            ModelInfo { id: "ace-flash".into(), name: "ACE-Step Flash".into(), available: true, loaded: true, note: None },
            ModelInfo { id: "other".into(), name: "Other model (not installed)".into(), available: false, loaded: false, note: None },
        ];
        self.model_sel = Some("ace-flash".into());
        self.jobs = vec![
            Job { id: "j1".into(), spec: JobSpec::Generate(GenerateRequest::default()), status: JobStatus::Running,
                stage: "music".into(), progress: Some(0.42), error: None, song_id: None, split_job_id: None, created_at: now() - 75 },
            Job { id: "j2".into(), spec: JobSpec::Split { song_id: "m2".into() }, status: JobStatus::Running,
                stage: "separating".into(), progress: Some(0.3), error: None, song_id: Some("m2".into()), split_job_id: None, created_at: 0 },
        ];
        self.my_generate = Some("j1".into());
        self.agent = Some(AgentChange { song_id: "m1".into(), what: "sound of synth lead".into(), undone: false });
        self.caption = TextEdit::new("dark synthwave with arpeggios");
        self.lyrics = TextEdit::new("[Verse 1]\nLanterns in the harbor, salt upon the wind\nEvery boat is sleeping, every door is pinned\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Verse 2]\nFootsteps on the cobbles, echoes in the square\nSomeone hums a melody that hangs upon the air\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Bridge]\nAnd if the morning never comes\nWe will sing until it does\n[Outro]\nHold the light");
        self.soundfont = true;
        let pick = if std::env::var("STUDIO_GUI_MOCK_SONG").as_deref() == Ok("2") { "m2" } else { "m1" };
        self.select(pick.into());
        match std::env::var("STUDIO_GUI_MOCK_EDITOR").as_deref() { Ok("drums") => self.open_editor("md", true), Ok(_) => self.open_editor("mm", true), _ => {} }
    }

    pub fn song(&self) -> Option<&Song> {
        let id = self.sel.as_ref()?;
        self.songs.iter().find(|s| &s.id == id)
    }

    /// The queued/running split job of `id`, if any.
    pub fn split_job(&self, id: &str) -> Option<&Job> {
        self.jobs.iter().find(|j| {
            matches!(j.status, JobStatus::Queued | JobStatus::Running)
                && (j.song_id.as_deref() == Some(id) || matches!(&j.spec, JobSpec::Split { song_id } if song_id == id))
                && matches!(j.spec, JobSpec::Split { .. })
        })
    }

    /// Select a song: stop playback, load its full mix and its tracks (if any).
    pub fn select(&mut self, id: String) {
        let Some(song) = self.songs.iter().find(|s| s.id == id).cloned() else { return };
        log!("select song {} {:?} ({} tracks)", song.id, song.title, song.tracks.len());
        self.close_editor();
        self.close_effects();
        self.curve_open = None;
        (self.section, self.arrange, self.game_open, self.game_level) = (None, None, false, None);

        self.sel = Some(id);
        self.load_gen += 1;
        self.full = None;
        self.mix = Mix::None;
        self.play_when_ready = false;
        self.start_at = None;
        self.original = false;
        self.show_silent = false;
        self.export_msg = None;
        self.renaming = false;
        self.confirm_delete = false;
        self.set_loop(None);
        if let Some(a) = &self.audio { a.set_tracks(vec![], false, || ()); }
        let (g, path, inbox) = (self.load_gen, song.audio.clone(), self.inbox.clone());
        if self.mock {
            let r = waveform::load(&path, waveform::BUCKETS);
            self.handle(Msg::FullLoaded(g, r));
        } else {
            std::thread::spawn(move || inbox.push(Msg::FullLoaded(g, waveform::load(&path, waveform::BUCKETS))));
        }
        self.sync_lanes();
        self.live_time.set("0:00");
        self.live_playhead.set(playhead_shape(0.0));
        self.live_progress.set(progress_shape(0.0));
    }

    /// Make the lanes match the selected song: its stems and MIDI tracks (an unsplit song without
    /// MIDI has none, just the full mix). Audio already loaded is kept; new files are loaded.
    fn sync_lanes(&mut self) {
        self.sync_editor();
        // Or once it has a mix of its own: the player then goes through its fader and effects.
        let whole = self.fx_open.as_deref() == Some(AUDIO_LAYER) || self.curve_open.as_ref().is_some_and(|c| c.0 == AUDIO_LAYER) || self.game_open;
        let song = self.song().filter(|s| s.is_split() || !s.midi.is_empty() || s.is_mixed() || whole).cloned();
        let layers = song.as_ref().map(|s| s.layers()).unwrap_or_default();
        let same = layers.len() == self.lanes.len() && layers.iter().zip(&self.lanes).all(|(a, b)| a.path == b.path && a.name == b.name);
        if same {
            for (l, new) in self.lanes.iter_mut().zip(layers) { l.mix = new.mix; }
            self.apply_gains();
            return;
        }
        let mut old = std::mem::take(&mut self.lanes);
        self.lanes = layers.into_iter().map(|l| {
            let song = song.as_ref().unwrap();
            Lane {
                // The same file in another format (old songs are compressed) sounds the same.
                loaded: old.iter_mut().find(|o| o.path.with_extension("") == l.path.with_extension("")).and_then(|o| o.loaded.take()),
                midi: song.midi.iter().find(|m| m.name == l.name).map(|m| m.id.clone()),
                silent: song.tracks.iter().any(|t| t.name == l.name && t.peak < HIDE_BELOW),
                name: l.name, path: l.path, mix: l.mix,
            }
        }).collect();
        self.lanes_changed = true;
        self.lane_gen += 1;
        let missing: Vec<(usize, PathBuf)> = self.lanes.iter().enumerate().filter(|(_, l)| l.loaded.is_none()).map(|(i, l)| (i, l.path.clone())).collect();
        for (i, path) in missing {
            let (g, inbox) = (self.lane_gen, self.inbox.clone());
            if self.mock {
                if let Ok(ld) = waveform::load(&path, waveform::BUCKETS) { self.lanes[i].loaded = Some(ld); }
            } else {
                std::thread::spawn(move || inbox.push(Msg::TrackLoaded(g, i, waveform::load(&path, waveform::BUCKETS))));
            }
        }
        self.refresh_mix();
    }

    pub fn ensure_audio(&mut self) -> Option<audio::Audio> {
        if self.audio.is_none() {
            match audio::Audio::start() {
                Ok(a) => { a.set_loop(self.loop_range); self.audio = Some(a); }
                Err(e) => { self.audio_err = Some(e.clone()); self.notice = format!("audio: {e}"); }
            }
        }
        self.audio.clone()
    }

    pub fn apply_gains(&self) {
        let Some(a) = &self.audio else { return };
        let song = self.song();
        let grid = song.map_or(Beats { bpm: 120.0, first: 0.0, per_bar: 4 }, |s| s.grid());
        match self.mix {
            Mix::Full => for i in [0, audio::MASTER_STRIP] { a.set_strip(i, &TrackMix::default(), true, &[], &grid); },
            // The mixer still holds the lanes from before: their faders would move the wrong tracks.
            _ if self.lanes_changed => {}
            _ => {
                let set = |i: usize, name: &str, mix: TrackMix, heard: bool| {
                    let mut mix = mix;
                    let mut curves = song.map(|s| s.curves(name)).unwrap_or_default();
                    if self.fx_bypass && self.fx_open.as_deref() == Some(name) {
                        mix.fx = Fx::default();
                        curves.retain(|c| c.param == "volume" || c.param == "pan");
                    }
                    a.set_strip(i, &mix, heard, &curves, &grid);
                };
                let mix: Vec<TrackMix> = self.lanes.iter().map(|l| l.mix).collect();
                let mut audible = heard(&mix);
                if let (Some(level), Some(game)) = (self.game_level, song.map(|s| s.game_mix())) {
                    // As in the game: what has come in up to this level.
                    audible = self.lanes.iter().map(|l| (1..=level).contains(game.levels.get(&l.name).unwrap_or(&0))).collect();
                }
                for ((i, l), heard) in self.lanes.iter().enumerate().zip(audible) { set(i, &l.name, l.mix, heard); }
                set(audio::MASTER_STRIP, MASTER, song.map(|s| s.master).unwrap_or_default(), true);
            }
        }
    }

    /// Load the right source into the mixer: stems when the song is split and not "Original",
    /// else the full mix. Keeps the position when switching.
    pub fn refresh_mix(&mut self) {
        let stems_ready = !self.lanes.is_empty() && self.lanes.iter().all(|l| l.loaded.is_some());
        // While a changed track loads, what is playing goes on.
        if !self.original && !stems_ready && self.mix == Mix::Stems && !self.lanes.is_empty() { return; }
        let want = if !self.original && stems_ready { Mix::Stems } else if self.full.is_some() { Mix::Full } else { Mix::None };
        if want == Mix::None || (want == self.mix && !(want == Mix::Stems && self.lanes_changed)) { self.apply_gains(); return; }
        let Some(a) = self.ensure_audio() else { return };
        let keep = self.mix != Mix::None;
        let tracks = match want {
            Mix::Stems => self.lanes.iter().map(|l| l.loaded.as_ref().unwrap().data.clone()).collect(),
            _ => vec![self.full.as_ref().unwrap().data.clone()],
        };
        self.mix = want;
        if want == Mix::Stems { self.lanes_changed = false; }
        a.set_tracks(tracks, keep, || self.apply_gains());
        log!("mixer now plays {:?} (keep position: {keep}, at {:.2}s)", want, a.sh.pos_secs());
        if let Some(at) = self.start_at.take() { a.seek_secs(at); }
        if self.play_when_ready { self.play_when_ready = false; self.start_playback(); }
    }

    fn start_playback(&mut self) {
        let Some(a) = self.ensure_audio() else { return };
        a.play();
        self.playing = true;
        log!("play from {:.2}s ({:?})", a.sh.pos_secs(), self.mix);
        if self.autotest == Autotest::Play {
            let inbox = self.inbox.clone();
            std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_secs(3)); inbox.push(Msg::AutotestCheck); });
        }
    }

    pub fn toggle_play(&mut self) {
        if self.playing {
            if let Some(a) = &self.audio { a.pause(); log!("pause at {:.2}s", a.sh.pos_secs()); }
            self.playing = false;
            return;
        }
        if self.sel.is_none() { self.notice = "select a song first".into(); log!("play clicked without a song"); return; }
        if self.mix == Mix::None {
            self.play_when_ready = true;
            log!("play clicked: audio still loading, will start when ready");
            self.notice = "loading audio…".into();
        } else { self.start_playback(); }
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.play_when_ready = false;
        if let Some(a) = &self.audio { a.stop(); }
    }

    pub fn to_start(&mut self) {
        log!("back to start");
        if let Some(a) = &self.audio { a.seek_secs(0.0); }
    }

    pub fn seek(&mut self, frac: f32) {
        let Some(a) = &self.audio else { return };
        let len = a.sh.len_secs();
        if len <= 0.0 { return; }
        a.seek_secs(len * frac as f64);
        // Dragging fires many events: log at most ~3 per second.
        if self.last_seek_log.is_none_or(|t| t.elapsed().as_millis() > 300) {
            self.last_seek_log = Some(Instant::now());
            log!("seek to {:.2}s", len * frac as f64);
        }
    }

    pub fn set_original(&mut self, on: bool) {
        log!("original toggle -> {on}");
        self.original = on;
        self.refresh_mix();
    }

    pub fn toggle_mute(&mut self, i: usize) {
        self.change_mix(i, |m| m.mute = !m.mute);
        if let Some(l) = self.lanes.get(i) { log!("mute {} -> {}", l.name, l.mix.mute); }
    }
    pub fn toggle_solo(&mut self, i: usize) {
        self.change_mix(i, |m| m.solo = !m.solo);
        if let Some(l) = self.lanes.get(i) { log!("solo {} -> {}", l.name, l.mix.solo); }
    }

    /// Change track `i` of the mix: heard at once, saved a moment later.
    pub fn change_mix(&mut self, i: usize, f: impl FnOnce(&mut TrackMix)) {
        let Some(name) = self.lanes.get(i).map(|l| l.name.clone()) else { return };
        self.change_mix_of(&name, f);
    }

    /// The same by name; `MASTER` is the whole mix.
    pub fn change_mix_of(&mut self, name: &str, f: impl FnOnce(&mut TrackMix)) {
        let Some(id) = self.sel.clone() else { return };
        let Some(mix) = self.songs.iter_mut().find(|s| s.id == id).and_then(|s| s.mix_mut(name)) else { return };
        f(mix);
        let mix = *mix;
        if let Some(l) = self.lanes.iter_mut().find(|l| l.name == name) { l.mix = mix; }
        self.mix_changed(None);
    }

    /// Heard at once, saved a moment later: a slider sends many changes, one save per 0.4 s.
    /// `curve`: the one that changed, if it was one.
    fn mix_changed(&mut self, curve: Option<(String, String)>) {
        // A song played as one file gets a lane when it has a mix of its own.
        if self.lanes.is_empty() { self.sync_lanes(); }
        self.apply_gains();
        let Some(id) = self.sel.clone().filter(|_| !self.mock) else { return };
        self.mix_unsaved.entry(id).or_default().extend(curve);
        if !std::mem::replace(&mut self.mix_save_due, true) {
            let inbox = self.inbox.clone();
            std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(400)); inbox.push(Msg::SaveMix); });
        }
    }

    pub fn reset_mix(&mut self) {
        log!("reset mix");
        for i in 0..self.lanes.len() {
            // Muted MIDI tracks stay muted: they double a stem.
            let keep_mute = self.lanes[i].midi.is_some();
            self.change_mix(i, |m| *m = TrackMix { mute: m.mute && keep_mute, ..Default::default() });
        }
        self.change_mix_of(MASTER, |m| *m = TrackMix::default());
        let curves: Vec<_> = self.song().map(|s| s.automation.clone()).unwrap_or_default();
        for c in curves { self.set_curve(Automation { points: vec![], ..c }); }
    }

    /// Send the changed mixes, one after the other: the next goes out when the server has answered.
    fn save_mix(&mut self) {
        if self.mix_saving.is_some() { return; }
        while let Some((id, curves)) = self.mix_unsaved.pop_first() {
            let Some(song) = self.songs.iter().find(|s| s.id == id) else { continue };
            let tracks = song.mixes();
            let curve = |(track, param): &(String, String)| {
                let points = song.automation.iter().find(|a| a.track == *track && a.param == *param).map(|a| a.points.clone()).unwrap_or_default();
                Automation { track: track.clone(), param: param.clone(), points }
            };
            // Of a track that is gone meanwhile there is nothing left to save.
            let changed = curves.iter().filter(|c| tracks.iter().any(|(name, _)| *name == c.0)).map(curve).collect();
            let edit = SongEdit { mix: Some(tracks.into_iter().collect()), automation: Some(changed), ..Default::default() };
            api::save_mix(&self.inbox, &id, edit);
            self.mix_saving = Some((id, curves));
            return;
        }
    }

    /// The server has a mix, or not: then it stays unsaved, and goes with the next change or when the
    /// server is back.
    fn mix_saved(&mut self, id: &str, res: Result<(), String>) {
        let sent = self.mix_saving.take_if(|(s, _)| s == id);
        if let Err(e) = res {
            if let Some((id, curves)) = sent.filter(|_| self.songs.iter().any(|s| s.id == id)) { self.mix_unsaved.entry(id).or_default().extend(curves); }
            self.notice = format!("saving the mix failed: {e}");
            log!("notice: {}", self.notice);
            // Whichever song it was: the others wait behind it.
            self.export_failed(None, &e);
            return;
        }
        // Changed meanwhile, or another song.
        if !self.mix_save_due { self.save_mix(); }
        self.export_if_saved();
    }

    /// A song from the server replaces ours, except for mix changes it has not received yet.
    fn keep_unsaved_mix(&self, new: &mut Song) {
        let saving = self.mix_saving.as_ref().filter(|(id, _)| *id == new.id).map(|(_, curves)| curves);
        let unsaved = self.mix_unsaved.get(&new.id);
        if saving.is_none() && unsaved.is_none() { return; }
        let Some(old) = self.songs.iter().find(|s| s.id == new.id) else { return };
        for (name, mix) in old.mixes() {
            if let Some(m) = new.mix_mut(&name) { *m = mix; }
        }
        for (track, param) in saving.into_iter().chain(unsaved).flatten().filter(|c| old.mixes().iter().any(|(name, _)| *name == c.0)) {
            if new.mix_mut(track).is_none() { continue; }
            let points = old.automation.iter().find(|a| a.track == *track && a.param == *param).map(|a| a.points.clone()).unwrap_or_default();
            new.set_curve(Automation { track: track.clone(), param: param.clone(), points });
        }
    }

    /// Export a song as soon as the server has every change of its mix and notes.
    fn export_once_saved(&mut self, id: String, what: Export) {
        self.export_busy = true;
        self.export_msg = None;
        self.export_waiting = Some((id, what));
        self.save_editor();
        self.save_mix();
        self.export_if_saved();
    }

    fn export_if_saved(&mut self) {
        let Some((id, _)) = &self.export_waiting else { return };
        let mix = self.mix_unsaved.contains_key(id) || self.mix_saving.as_ref().is_some_and(|(s, _)| s == id);
        if mix || self.editor.iter().chain(&self.closing).any(|e| e.song == *id && e.unsaved()) { return; }
        match self.export_waiting.take() {
            Some((id, Export::Song(req))) => api::export(&self.inbox, &id, req),
            Some((id, Export::Game(req))) => api::export_game(&self.inbox, &id, req),
            None => {}
        }
    }

    /// A change could not be saved: an export (of this song, or any) would not be what is heard.
    fn export_failed(&mut self, id: Option<&str>, why: &str) {
        let Some((id, _)) = self.export_waiting.take_if(|(s, _)| id.is_none_or(|id| s == id)) else { return };
        self.handle(Msg::Exported(id, Err(format!("the last changes could not be saved: {why}"))));
    }

    pub fn transcribe(&mut self, i: usize) {
        let (Some(id), Some(l)) = (&self.sel, self.lanes.get(i)) else { return };
        log!("to MIDI clicked: {} of {id}", l.name);
        api::transcribe(&self.inbox, id, &l.name);
    }

    /// Play the edited track with a sampled instrument.
    pub fn use_program(&mut self, program: u8) {
        if let Some(e) = &mut self.editor { e.set_program(program); }
        self.save_editor();
    }

    pub fn delete_midi(&mut self, i: usize) {
        let (Some(song), Some(id)) = (&self.sel, self.lanes.get(i).and_then(|l| l.midi.as_ref())) else { return };
        log!("delete MIDI track {}", self.lanes[i].name);
        api::delete_midi(&self.inbox, song, id);
    }

    /// Do what an agent asked for, exactly as the buttons do it.
    fn follow(&mut self, c: AppCommand) {
        log!("agent: {c:?}");
        // Answer with what we show, even if that stays the same.
        self.view_sent.1 = None;
        let id = match &c {
            AppCommand::Show { song_id, .. } | AppCommand::Play { song_id, .. } | AppCommand::Loop { song_id, .. } | AppCommand::GameLevel { song_id, .. } => Some(song_id.clone()),
            AppCommand::Pause => None,
        };
        if let Some(id) = id.filter(|id| self.sel.as_ref() != Some(id)) { self.select(id); }
        match c {
            AppCommand::Show { track, sound, effects, .. } => if let Some(t) = track { if effects { self.open_effects(&t); } else { self.open_editor(&t, sound); } },
            AppCommand::Play { from, original, .. } => {
                if let Some(o) = original.filter(|o| *o != self.original) { self.set_original(o); }
                if self.mix == Mix::None {
                    self.start_at = from;
                    self.play_when_ready = true;
                    return;
                }
                if let (Some(at), Some(a)) = (from, &self.audio) { a.seek_secs(at); }
                self.start_playback();
            }
            AppCommand::Pause => if self.playing { self.toggle_play(); },
            AppCommand::Loop { range, .. } => self.set_loop(range),
            AppCommand::GameLevel { level, .. } => { if level.is_some() { self.open_game(); } self.set_game_level(level); }
        }
    }

    pub fn view(&self) -> View {
        let e = self.editor.as_ref();
        View {
            song_id: self.sel.clone(),
            playing: self.playing,
            position: self.audio.as_ref().map_or(0.0, |a| a.sh.pos_secs()),
            loop_range: self.loop_range,
            original: self.original,
            game_level: self.game_level,
            track: e.map(|e| e.name.clone()).or(self.fx_open.clone()),
            note: e.and_then(|e| e.notes.get(e.selected?).copied()),
            piece: e.filter(|e| e.drums).map(|e| e.piece.to_string()),
            bars: e.map(|e| (e.bar + 1, e.bar + e.bars)),
        }
    }

    /// Tell the server what we show, when that changed. While playing the position moves by
    /// itself: only a jump is news.
    fn report_view(&mut self) {
        if self.mock || !self.online || self.view_sending { return; }
        let now = self.view();
        let (last, at) = &self.view_sent;
        let moved = if last.playing { at.map_or(0.0, |t| t.elapsed().as_secs_f64()) } else { 0.0 };
        let jumped = (now.position - last.position - moved).abs() > if now.playing { 0.4 } else { 0.01 };
        if at.is_some() && !jumped && (View { position: 0.0, ..now.clone() }) == (View { position: 0.0, ..last.clone() }) { return; }
        self.view_sent = (now.clone(), Some(Instant::now()));
        self.view_sending = true;
        api::send_view(&self.inbox, now);
    }

    pub fn start_rename(&mut self) {
        let Some(title) = self.song().map(|s| s.title.clone()) else { return };
        self.title_edit = TextEdit::new(title);
        self.renaming = true;
    }

    pub fn finish_rename(&mut self) {
        self.renaming = false;
        let title = self.title_edit.text.trim().to_string();
        let Some(song) = self.song() else { return };
        if title.is_empty() || title == song.title { return; }
        log!("rename {} to {title:?}", song.id);
        api::edit_song(&self.inbox, &song.id, SongEdit { title: Some(title), ..Default::default() }, "rename");
    }

    pub fn delete_selected(&mut self) {
        self.confirm_delete = false;
        let Some(id) = self.sel.clone() else { return };
        log!("delete confirmed: {id}");
        api::delete_song(&self.inbox, &id);
    }

    fn on_song_deleted(&mut self, id: &str) {
        log!("song deleted: {id}");
        self.songs.retain(|s| s.id != id);
        self.mix_unsaved.remove(id);
        self.closing.retain(|e| e.song != id);
        self.export_failed(Some(id), "the song was deleted");
        if self.sel.as_deref() != Some(id) { return; }
        self.stop();
        if let Some(a) = &self.audio { a.set_tracks(vec![], false, || ()); }
        self.sel = None;
        self.editor = None;
        self.full = None;
        self.lanes.clear();
        self.mix = Mix::None;
        // Loads still under way are for a song that is gone.
        self.load_gen += 1;
        self.lane_gen += 1;
    }

    pub fn set_loop(&mut self, range: Option<(f64, f64)>) {
        if range.is_none() { self.export_loop = false; }
        self.loop_range = range;
        if let Some(a) = &self.audio { a.set_loop(range); }
    }

    /// Dragging over the ruler, `from`..`to` as fractions of the song. A click removes the loop.
    pub fn drag_loop(&mut self, from: f32, to: f32, done: bool) {
        let Some(song) = self.song() else { return };
        let len = song.duration_secs;
        if len <= 0.0 { return; }
        // The first and last whole beat inside the song; one shorter than a beat has nothing to snap to.
        let beats = song.beats.filter(|_| self.snap).map(|g| (g, g.at(0.0).ceil(), g.at(len).floor())).filter(|(_, first, last)| last - first >= 1.0);
        let (a, b) = (from.min(to) as f64 * len, from.max(to) as f64 * len);
        if b - a < len * 0.004 {
            if done && self.loop_range.is_some() { log!("loop off"); self.set_loop(None); }
            return;
        }
        let range = match beats {
            // Whole beats: at least one, inside the song.
            Some((g, first, last)) => {
                let from = g.at(a).round().clamp(first, last - 1.0);
                (g.secs(from), g.secs(g.at(b).round().clamp(from + 1.0, last)))
            }
            None => (a, b),
        };
        self.set_loop(Some(range));
        if done { log!("loop {:.3}s to {:.3}s", range.0, range.1); }
    }

    /// The measured bar lines can start on the wrong beat: move them by one.
    pub fn shift_bars(&mut self, by: f64) {
        let Some(song) = self.song() else { return };
        let Some(mut g) = song.beats else { return };
        g.first = g.secs(by).rem_euclid(g.per_bar as f64 * 60.0 / g.bpm);
        let id = song.id.clone();
        log!("bar lines moved by {by} beat: {g:?}");
        if let Some(s) = self.songs.iter_mut().find(|s| s.id == id) { s.beats = Some(g); }
        if !self.mock { api::edit_song(&self.inbox, &id, SongEdit { beats: Some(g), ..Default::default() }, "moving the bar lines"); }
    }

    /// A new take from the playhead on. The song itself is kept.
    pub fn retake_selected(&mut self) {
        if self.generating() { return; }
        let Some(id) = self.sel.clone() else { return };
        let from = self.audio.as_ref().map_or(0.0, |a| a.sh.pos_secs());
        log!("retake clicked: {id} from {from:.2}s");
        self.sending = Some(Instant::now());
        api::retake(&self.inbox, &id, from);
    }

    /// Split button: one split per song at a time.
    pub fn split_selected(&mut self) {
        let Some(song) = self.song() else { return };
        let id = song.id.clone();
        if song.is_split() { log!("split clicked on already split song {id}"); return; }
        if self.split_job(&id).is_some() || self.split_sending.as_ref().is_some_and(|(s, _)| *s == id) {
            log!("split clicked while already splitting {id}: ignored");
            return;
        }
        log!("split clicked: {id}");
        self.split_sending = Some((id.clone(), Instant::now()));
        api::split_song(&self.inbox, &id);
    }

    pub fn export_now(&mut self) {
        let Some(song) = self.song().cloned() else { return };
        if self.export_busy { log!("export clicked while exporting: ignored"); return; }
        let dir = self.export_dir.text.trim().to_string();
        if dir.is_empty() { self.export_msg = Some(Err("choose a destination folder".into())); return; }
        let tracks: Vec<String> = song.layers().into_iter().map(|l| l.name).filter(|n| n != AUDIO_LAYER).filter(|n| !self.export_skip.contains(n)).collect();
        let req = ExportRequest {
            dest_dir: PathBuf::from(expand_home(&dir)),
            format: self.export_format,
            mix: self.export_mix,
            original: self.original,
            tracks: Some(tracks),
            daw: self.export_daw && song.beats.is_some() && !self.export_loop,
            range: self.loop_range.filter(|_| self.export_loop).map(|(a, b)| [a, b]),
            name: None,
        };
        log!("export clicked: song {} as {:?}, mix={}, tracks={:?} -> {}", song.id, req.format, req.mix, req.tracks, req.dest_dir.display());
        self.export_once_saved(song.id, Export::Song(req));
    }

    pub fn import_now(&mut self) {
        let p = self.import_path.text.trim().to_string();
        if p.is_empty() { self.notice = "import failed: type a file path first".into(); log!("import clicked with empty path"); return; }
        log!("import clicked: {p} split={}", self.import_split);
        api::import_path(&self.inbox, Path::new(&p), self.import_split);
    }

    /// Our last Generate click is still being sent, queued or made.
    pub fn generating(&self) -> bool {
        self.sending.is_some() || self.jobs.iter().any(|j| {
            Some(&j.id) == self.my_generate.as_ref() && matches!(j.status, JobStatus::Queued | JobStatus::Running)
        })
    }

    pub fn cancel_job(&mut self, id: &str) {
        if self.cancelling.iter().any(|x| x == id) { return; }
        log!("cancel clicked: job {id}");
        self.cancelling.push(id.to_string());
        api::cancel(&self.inbox, id);
    }

    pub fn generate(&mut self) {
        if self.generating() { log!("generate clicked while generating: ignored"); return; }
        let t = |e: &TextEdit| e.text.trim().to_string();
        let opt = |e: &TextEdit| Some(t(e)).filter(|x| !x.is_empty());
        if !self.online { self.notice = "server offline: start studiod".into(); log!("generate clicked while offline"); return; }
        if t(&self.caption).is_empty() { self.notice = "caption is empty: describe the music first".into(); log!("generate clicked with empty caption"); return; }
        let req = GenerateRequest {
            caption: t(&self.caption), lyrics: opt(&self.lyrics),
            duration: opt(&self.duration).and_then(|x| x.parse().ok()),
            bpm: opt(&self.bpm).and_then(|x| x.parse().ok()),
            keyscale: opt(&self.key), then_split: self.then_split,
            model: self.model_sel.clone(), ..Default::default()
        };
        log!("generate clicked: caption={:?} lyrics={} chars duration={:?} bpm={:?} key={:?} model={:?} then_split={}",
            req.caption, req.lyrics.as_deref().map_or(0, str::len), req.duration, req.bpm, req.keyscale, req.model, req.then_split);
        self.sending = Some(Instant::now());
        self.notice = "sending to server…".into();
        api::generate(&self.inbox, &req);
    }

    fn on_song_event(&mut self, mut sg: Song) {
        self.keep_unsaved_mix(&mut sg);
        match self.songs.iter().position(|x| x.id == sg.id) {
            Some(i) => {
                log!("song changed: {} {:?} tracks {} -> {}", sg.id, sg.title, self.songs[i].tracks.len(), sg.tracks.len());
                self.songs[i] = sg.clone();
                if self.sel.as_deref() == Some(&sg.id) { self.sync_lanes(); }
            }
            None => {
                log!("song added: {} {:?} tracks={}", sg.id, sg.title, sg.tracks.len());
                let id = sg.id.clone();
                self.songs.insert(0, sg);
                if self.playing { log!("not selecting the new song: something is playing"); } else { self.select(id); }
            }
        }
    }

    fn maybe_autotest_songs(&mut self) {
        if self.autotest_fired { return; }
        match self.autotest {
            Autotest::Export => {
                // Newest split song, as MP3, full mix + every track, into STUDIO_GUI_EXPORT_DIR.
                let Some(id) = self.songs.iter().find(|s| s.is_split()).map(|s| s.id.clone()) else { return };
                self.autotest_fired = true;
                log!("autotest: selecting newest split song ({id}) and pressing Export (mp3)");
                self.select(id);
                self.export_open = true;
                self.export_format = ExportFormat::Mp3;
                if let Ok(d) = std::env::var("STUDIO_GUI_EXPORT_DIR") { self.export_dir = TextEdit::new(d); }
                self.export_now();
            }
            Autotest::Split => {
                let Some(id) = self.songs.iter().find(|s| s.tracks.is_empty()).map(|s| s.id.clone()) else { return };
                self.autotest_fired = true;
                log!("autotest: selecting newest song without tracks ({id}) and pressing Split");
                self.select(id);
                self.split_selected();
            }
            Autotest::Play => {
                let Some(id) = self.songs.first().map(|s| s.id.clone()) else { return };
                self.autotest_fired = true;
                log!("autotest: selecting newest song ({id}) and pressing play");
                self.select(id);
                self.toggle_play();
            }
            _ => {}
        }
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Online(o) => {
                // A new server knows nothing yet.
                if o { self.view_sent.1 = None; self.view_sending = false; }
                if o != self.online { log!("server {}", if o { "online" } else { "offline" }); } self.online = o;
                // What could not be saved while it was away.
                if o { self.save_editor(); self.save_mix(); }
            }
            Msg::Tick => {}
            Msg::Songs(mut v) => {
                for s in &mut v { self.keep_unsaved_mix(s); }
                log!("loaded {} songs ({} split)", v.len(), v.iter().filter(|s| s.is_split()).count());
                self.songs = v;
                // Keep the selection alive; refresh tracks if the selected song changed under us.
                if self.sel.is_some() {
                    if self.song().is_none() { self.sel = None; }
                    self.sync_lanes();
                }
                self.maybe_autotest_songs();
            }
            Msg::Jobs(v) => self.jobs = v,
            Msg::MusicModels(v) => {
                if self.model_sel.as_ref().is_none_or(|id| !v.iter().any(|m| &m.id == id && m.available)) {
                    self.model_sel = v.iter().find(|m| m.available).map(|m| m.id.clone());
                }
                self.music_models = v;
                // Test hook: fill the form and press Generate exactly like the button does.
                if self.autotest == Autotest::Generate && !self.autotest_fired && self.online {
                    self.autotest_fired = true;
                    self.caption = TextEdit::new("cozy acoustic folk for a harbor village level");
                    self.lyrics = TextEdit::new("[Verse 1]\nLanterns in the harbor, salt upon the wind\nEvery boat is sleeping, every door is pinned\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Verse 2]\nFootsteps on the cobbles, echoes in the square\nSomeone hums a melody that hangs upon the air\n[Chorus]\nHold the light, hold the light\nThrough the long and quiet night\n[Bridge]\nAnd if the morning never comes\nWe will sing until it does\n[Outro]\nHold the light");
                    self.duration = TextEdit::new("30");
                    log!("autotest: pressing Generate");
                    self.generate();
                }
            }
            Msg::Models(st) => self.model_state = Some(st),
            Msg::Notice(n) => {
                log!("notice: {n}");
                self.notice = n
            }
            Msg::Asked(ask, res) => {
                let what = match &ask {
                    Ask::Generate | Ask::Retake => {
                        self.sending = None;
                        self.my_generate = res.as_ref().ok().map(|j| j.id.clone());
                        if matches!(ask, Ask::Retake) { "retake" } else { "generate" }
                    }
                    Ask::Import => "import",
                    Ask::Transcribe => "to MIDI",
                    Ask::Split(id) => {
                        if self.split_sending.as_ref().is_some_and(|(s, _)| s == id) { self.split_sending = None; }
                        "split"
                    }
                };
                self.notice = match &res { Ok(_) => format!("{what}: accepted"), Err(e) => format!("{what} failed: {e}") };
                log!("notice: {}", self.notice);
                // Events may already have brought a newer state of this job.
                if let Ok(j) = res && !self.jobs.iter().any(|x| x.id == j.id) { self.jobs.insert(0, j); }
            }
            Msg::Event(e) => match e {
                Event::Job(j) => {
                    match self.jobs.iter_mut().find(|x| x.id == j.id) {
                        Some(x) => {
                            if x.status != j.status || x.stage != j.stage {
                                log!("job {} {:?} stage={} error={:?}", j.id, j.status, j.stage, j.error);
                            }
                            *x = j
                        }
                        None => { log!("job {} new {:?} stage={} song={:?}", j.id, j.status, j.stage, j.song_id); self.jobs.insert(0, j) }
                    }
                }
                Event::Song(sg) => self.on_song_event(sg),
                Event::SongDeleted { id } => {
                    if self.agent.as_ref().is_some_and(|a| a.song_id == id) { self.agent = None; }
                    self.on_song_deleted(&id);
                }
                Event::Samples { names } => self.samples = names,
                Event::App(c) => self.follow(c),
                Event::Agent(c) => { log!("agent changed: {c:?}"); self.agent = Some(c); }
                Event::Models { state } => { log!("model state: {state:?}"); self.model_state = Some(state) }
            },
            Msg::FullLoaded(g, r) => {
                if g != self.load_gen { return; }
                match r {
                    Ok(ld) => { log!("full mix loaded"); self.full = Some(ld); self.refresh_mix(); }
                    Err(e) => { log!("full mix load failed: {e}"); self.notice = format!("load failed: {e}") }
                }
            }
            Msg::TrackLoaded(g, i, r) => {
                if g != self.lane_gen { return; }
                match r {
                    Ok(ld) => if let Some(l) = self.lanes.get_mut(i) { l.loaded = Some(ld); },
                    Err(e) => { log!("track load failed: {e}"); self.notice = format!("load failed: {e}") }
                }
                self.refresh_mix();
            }
            Msg::Ended => { if self.playing { log!("playback ended"); } self.playing = false }
            Msg::CancelAsked(id, r) => if let Err(e) = r {
                self.cancelling.retain(|x| *x != id);
                self.notice = format!("cancel failed: {e}");
                log!("notice: {}", self.notice);
            },
            Msg::SaveMix => { self.mix_save_due = false; self.save_mix(); }
            Msg::MixSaved(id, r) => self.mix_saved(&id, r),
            Msg::ViewSent => self.view_sending = false,
            Msg::SaveEditor => self.save_editor(),
            Msg::EditorSaved(track, r) => self.editor_saved(&track, r),
            Msg::MidiAdded(song) => self.midi_added(song),
            Msg::Soundfont(on) => self.soundfont = on,
            Msg::Samples(names) => self.samples = names,
            Msg::SampleMade(piece, name) => {
                if !self.samples.contains(&name) { self.samples.push(name.clone()); }
                self.edit(|e| e.use_sample(piece, Some(name)));
            }
            Msg::TurnPage => {
                let at = self.audio.as_ref().map_or(0.0, |a| a.sh.pos_secs());
                self.edit(|e| e.show_time(at));
            }
            Msg::EditFailed(e) => { log!("notice: {e}"); self.notice = e; }
            Msg::Exported(id, r) => {
                self.export_busy = false;
                self.export_note.clear();
                let msg = match r {
                    Ok(r) => {
                        log!("exported {} files: {:?}", r.written.len(), r.written);
                        let dir = r.written.first().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
                        if !r.notes.is_empty() { self.export_note = r.notes.join("; "); }
                        Ok((r.written.len(), dir))
                    }
                    Err(e) => { log!("export failed: {e}"); Err(e) }
                };
                // The panel shows the selected song: not the place for another one's result.
                if self.sel.as_deref() == Some(&id) { self.export_msg = Some(msg); }
            }
            Msg::AutotestCheck => {
                let pos = self.audio.as_ref().map(|a| a.sh.pos_secs()).unwrap_or(-1.0);
                let playing = self.audio.as_ref().is_some_and(|a| a.sh.playing.load(std::sync::atomic::Ordering::Relaxed));
                log!("autotest: playback position after 3s = {pos:.2}s (playing={playing}, mix={:?}) -> {}", self.mix,
                    if pos > 1.0 { "PLAYER ADVANCES" } else { "PLAYER DID NOT ADVANCE" });
                self.stop();
            }
        }
    }
}

fn setup(s: &mut State, waker: rune::Waker) {
    s.inbox.set_waker(waker);
    // Headless renders (--snap/--tree/--script) must not open the sound card or run timers.
    let headless = std::env::args().any(|a| matches!(a.as_str(), "--snap" | "--tree" | "--script"));
    if headless {
        log!("headless render: audio and timers off");
        if !s.mock { api::spawn_net(s.inbox.clone(), false); }
        return;
    }
    if s.ensure_audio().is_some() { s.refresh_mix(); }
    if !s.mock {
        api::spawn_net(s.inbox.clone(), true);
        // 1 Hz redraw so elapsed times keep moving during long silent stages (model loading).
        let inbox = s.inbox.clone();
        std::thread::spawn(move || loop { std::thread::sleep(std::time::Duration::from_secs(1)); inbox.push(Msg::Tick); });
    }
    // ~60 fps playhead / clock driver, reading the audio thread's atomic position.
    let (ph, pg, lt, inbox) = (s.live_playhead.clone(), s.live_progress.clone(), s.live_time.clone(), s.inbox.clone());
    let (ed, view) = (s.live_editor.clone(), s.editor_view.clone());
    let sh = s.audio.as_ref().map(|a| a.sh.clone());
    let Some(sh) = sh else { return };
    std::thread::spawn(move || {
        let (mut last, mut last_len, mut was_playing) = (f64::NAN, f64::NAN, false);
        let (mut last_view, mut turned) = ((0.0, 0.0), Instant::now());
        loop {
            std::thread::sleep(std::time::Duration::from_millis(16));
            let pos = sh.pos_secs();
            let last_pos = last;
            let len = sh.len_secs();
            let playing = sh.playing.load(std::sync::atomic::Ordering::Relaxed);
            if pos != last || len != last_len {
                last = pos;
                last_len = len;
                let frac = (pos / len.max(1e-6)) as f32;
                ph.set(playhead_shape(frac));
                pg.set(progress_shape(frac));
                lt.set(mm(pos));
            }
            let shown = [0, 1].map(|i: usize| f64::from_bits(view[i].load(std::sync::atomic::Ordering::Relaxed)));
            if shown[1] > shown[0] && (pos != last_pos || (shown[0], shown[1]) != last_view) {
                last_view = (shown[0], shown[1]);
                let at = (pos - shown[0]) / (shown[1] - shown[0]);
                ed.set(editor::head_shape(at as f32));
                // Follow the music, one page at a time.
                if playing && !(0.0..1.0).contains(&at) && turned.elapsed().as_millis() > 150 {
                    turned = Instant::now();
                    inbox.push(Msg::TurnPage);
                }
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
    s.report_view();
    changed
}

/// Space = play/pause, unless something has the keyboard: a text field, or a button reached with
/// Tab (clicks don't focus buttons, see `keyboard_focus_only` in the view).
fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if tx.focused().is_some() { return false; }
    match &e.key {
        Key::Text(t) if t == " " => {
            // Holding the key down must not flip play/pause over and over.
            if !tx.key_repeat() { log!("space: toggle play"); s.toggle_play(); }
            true
        }
        Key::Delete | Key::Backspace if s.editor.is_some() => { s.edit(|e| e.delete_selected()); true }
        Key::Command('z') if s.editor.is_some() => { let redo = e.mods.shift; s.edit(|e| if redo { e.redo() } else { e.undo() }); true }
        Key::Command('y') if s.editor.is_some() => { s.edit(|e| e.redo()); true }
        _ => false,
    }
}

fn main() {
    log::init();
    std::panic::set_hook(Box::new(|p| log!("PANIC: {p}")));
    let app = rune::App::new(AppSpec::<State> {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((1000.0, 640.0)),
        ..AppSpec::new("Studio", (1400.0, 900.0), State::new, view::view)
    });
    // macOS: a normal title bar above the view. By default its buttons lie on top of the caption field.
    // Dark like the view, which has no light theme.
    app.chrome(rune::Chrome { full_size_content: false, ..rune::Chrome::DEFAULT }).color_scheme(rune::ColorScheme::Dark).run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Mods, PhysicalInput, PhysicalKeyCode, Runtime};

    fn job(id: &str, spec: JobSpec, status: JobStatus) -> Job {
        Job { id: id.into(), spec, status, stage: String::new(), progress: None, error: None, song_id: None, split_job_id: None, created_at: 0 }
    }

    fn song(id: &str) -> Song {
        Song { id: id.into(), title: id.into(), source: SongSource::Imported { file_name: String::new() },
            audio: "/nonexistent.wav".into(), duration_secs: 1.0, tracks: vec![], midi: vec![], audio_mix: Default::default(), master: Default::default(), automation: vec![], sections: vec![], sections_by_hand: false, game: None, beats: None, beats_measured: true, beats_by_hand: false, can_retake: true, created_at: 0 }
    }

    /// "Play was toggled" without a sound card: no song is selected, so it only leaves a notice.
    fn take_toggled(rt: &mut Runtime<State>) -> bool {
        std::mem::take(&mut rt.state.notice) == "select a song first"
    }

    #[test]
    fn space_plays_after_a_click_but_not_in_a_text_field() {
        let mut rt = Runtime::new(State::new(), view::view, (1400.0, 900.0), Env::new(true, 1.0));
        rt.on_key = Some(on_key);
        rt.frame(0.0);
        let space = || KeyEvent { key: Key::Text(" ".into()), mods: Mods::default() };
        let split = rt.state.import_split;

        rt.click("import-split");
        rt.frame(0.1);
        assert_ne!(rt.state.import_split, split, "the click pressed it");
        rt.key(space());
        rt.frame(0.2);
        assert_ne!(rt.state.import_split, split, "Space did not press it again");
        assert!(take_toggled(&mut rt));

        rt.physical_key_input(
            PhysicalInput::Key { key: PhysicalKeyCode::Space, mods: Mods::default(), pressed: true, repeat: true, text: None, consumed_mods: Default::default() },
            space(), Some(' '));
        rt.frame(0.3);
        assert!(!take_toggled(&mut rt), "key repeat is ignored");

        rt.click("caption");
        rt.frame(0.4);
        rt.key(space());
        rt.frame(0.5);
        assert!(!take_toggled(&mut rt), "typing a space in a field");
        assert_eq!(rt.state.caption.text, " ");

        // Clicking a button takes the keyboard away from the field.
        rt.click("then-split");
        rt.frame(0.6);
        rt.key(space());
        rt.frame(0.7);
        assert!(take_toggled(&mut rt));
    }

    #[test]
    fn only_our_own_requests_change_the_buttons() {
        let mut s = State::new();
        s.sending = Some(Instant::now());
        s.split_sending = Some(("a".into(), Instant::now()));
        // An agent's jobs, and a failure of something else.
        s.handle(Msg::Event(Event::Job(job("x", JobSpec::Generate(Default::default()), JobStatus::Running))));
        s.handle(Msg::Asked(Ask::Split("b".into()), Err("no".into())));
        assert!(s.sending.is_some() && s.split_sending.is_some());

        s.handle(Msg::Asked(Ask::Split("a".into()), Ok(job("sa", JobSpec::Split { song_id: "a".into() }, JobStatus::Queued))));
        assert!(s.split_sending.is_none() && s.split_job("a").is_some());

        s.handle(Msg::Asked(Ask::Generate, Ok(job("mine", JobSpec::Generate(Default::default()), JobStatus::Queued))));
        assert!(s.sending.is_none() && s.generating());
        s.handle(Msg::Event(Event::Job(job("mine", JobSpec::Generate(Default::default()), JobStatus::Done))));
        assert!(!s.generating(), "the agent's job is still running but does not block the button");
    }

    #[test]
    fn cancel_button_acts_once_on_the_shown_job() {
        let mut s = State::new();
        s.online = true;
        s.songs = vec![song("a")];
        s.sel = Some("a".into());
        s.jobs = vec![
            job("g", JobSpec::Generate(Default::default()), JobStatus::Running),
            job("s", JobSpec::Split { song_id: "a".into() }, JobStatus::Queued),
            job("i", JobSpec::Import(ImportRequest { path: "/x/y.flac".into(), split: true }), JobStatus::Queued),
        ];
        let mut rt = Runtime::new(s, view::view, (1400.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        for (i, id) in ["g", "s", "i"].iter().enumerate() {
            rt.click(&format!("cancel/{id}"));
            rt.frame(0.1 * (i + 1) as f64);
            assert_eq!(rt.state.cancelling.len(), i + 1);
            assert_eq!(rt.state.cancelling[i], *id);
        }
        rt.state.cancel_job("g");
        assert_eq!(rt.state.cancelling.len(), 3, "a second click does nothing");
        // A failed request makes the button usable again.
        rt.state.handle(Msg::CancelAsked("g".into(), Err("offline".into())));
        assert!(!rt.state.cancelling.contains(&"g".to_string()));
    }

    fn split_song(id: &str) -> Song {
        let track = |n: &str| Track { name: n.into(), path: "/nonexistent.wav".into(), peak: 0.5, mix: Default::default() };
        Song { tracks: vec![track("drums"), track("bass")], ..song(id) }
    }

    #[test]
    fn mix_changes_survive_switching_songs_and_server_echoes() {
        let mut s = State::new();
        s.songs = vec![split_song("a"), split_song("b")];
        s.select("a".into());
        s.toggle_mute(1);
        s.change_mix(0, |m| m.volume = 0.5);
        // An older state of the song arrives before ours is saved.
        s.handle(Msg::Event(Event::Song(split_song("a"))));
        assert!(s.lanes[1].mix.mute && s.lanes[0].mix.volume == 0.5);
        s.select("b".into());
        assert!(!s.lanes[1].mix.mute);
        s.select("a".into());
        assert!(s.lanes[1].mix.mute);

        // Also while the save is under way, and after one that failed.
        s.handle(Msg::SaveMix);
        s.handle(Msg::Event(Event::Song(split_song("a"))));
        assert!(s.lanes[1].mix.mute);
        s.handle(Msg::MixSaved("a".into(), Err("offline".into())));
        s.handle(Msg::Event(Event::Song(split_song("a"))));
        assert!(s.lanes[1].mix.mute && s.notice.contains("offline"));

        // Once saved, the server's word counts: an agent moves a fader.
        s.handle(Msg::SaveMix);
        s.handle(Msg::MixSaved("a".into(), Ok(())));
        let mut agent = split_song("a");
        agent.tracks[0].mix.pan = -0.5;
        s.handle(Msg::Event(Event::Song(agent)));
        assert_eq!((s.lanes[0].mix.pan, s.lanes[1].mix.mute), (-0.5, false));
        s.reset_mix();
        assert!(!s.song().unwrap().is_mixed());
    }

    #[test]
    fn mixes_of_several_songs_are_saved_each_on_its_own_and_in_order() {
        let curve = |v| Automation { track: "drums".into(), param: "volume".into(), points: vec![(0.0, v)] };
        let mut s = State::new();
        s.songs = vec![split_song("a"), split_song("b")];
        s.select("a".into());
        s.set_curve(curve(0.5));
        // On to the next song before the first is saved.
        s.select("b".into());
        s.set_curve(Automation { param: "pan".into(), ..curve(1.0) });
        let key = |p: &str| BTreeSet::from([("drums".to_string(), p.to_string())]);
        assert_eq!((&s.mix_unsaved["a"], &s.mix_unsaved["b"]), (&key("volume"), &key("pan")));
        s.handle(Msg::SaveMix);
        assert_eq!(s.mix_saving, Some(("a".into(), key("volume"))));
        // Dragging on: nothing overtakes the save that is under way.
        s.change_mix(0, |m| m.volume = 0.3);
        s.handle(Msg::SaveMix);
        assert_eq!(s.mix_saving.as_ref().unwrap().0, "a");
        s.handle(Msg::MixSaved("a".into(), Ok(())));
        assert_eq!(s.mix_saving, Some(("b".into(), key("pan"))), "the next one goes by itself");
        s.handle(Msg::Event(Event::Song(split_song("b"))));
        assert!(s.lanes[0].mix.volume == 0.3 && s.song().unwrap().automation.len() == 1);
        // An export waits for the save.
        s.export_now();
        assert!(s.export_busy && s.export_waiting.is_some());
        s.handle(Msg::MixSaved("b".into(), Ok(())));
        assert!(s.export_busy && s.export_waiting.is_none() && s.mix_unsaved.is_empty());
        // A song that is deleted takes its changes with it.
        s.export_busy = false;
        s.change_mix(0, |m| m.volume = 0.4);
        s.handle(Msg::Event(Event::SongDeleted { id: "b".into() }));
        assert!(s.mix_unsaved.is_empty());
    }

    #[test]
    fn midi_tracks_come_and_go_while_the_song_plays() {
        let dir = std::env::temp_dir().join(format!("studio-gui-midi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = |name: &str| {
            let spec = hound::WavSpec { channels: 2, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(dir.join(name), spec).unwrap();
            for _ in 0..4800 { w.write_sample(1000i16).unwrap(); }
            w.finalize().unwrap();
            dir.join(name)
        };
        let midi = |path: &str| MidiTrack { id: "m".into(), name: "lead".into(), program: 80, drums: false, synth: None, kit: None,
            notes: vec![Note { start: 0.0, duration: 1.0, pitch: 60, velocity: 100 }], path: wav(path), mix: Default::default() };
        let mut s = State::new();
        s.audio = Some(audio::Audio::silent());
        s.songs = vec![Song { audio: wav("a.wav"), ..song("a") }];
        s.select("a".into());
        s.handle(Msg::FullLoaded(s.load_gen, waveform::load(&dir.join("a.wav"), 10)));
        assert!(s.lanes.is_empty() && s.mix == Mix::Full);

        // An agent adds a track: once loaded, the mixer plays the audio and the track.
        let with = |p: &str| Song { audio: dir.join("a.wav"), midi: vec![midi(p)], ..song("a") };
        let load = |s: &mut State| for i in 0..s.lanes.len() {
            if s.lanes[i].loaded.is_none() { let p = s.lanes[i].path.clone(); s.handle(Msg::TrackLoaded(s.lane_gen, i, waveform::load(&p, 10))); }
        };
        s.handle(Msg::Event(Event::Song(with("1.wav"))));
        assert_eq!(s.lanes.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["audio", "lead"]);
        assert!(s.mix == Mix::Full, "still loading");
        load(&mut s);
        assert!(s.mix == Mix::Stems && s.audio.as_ref().unwrap().tracks_loaded() == 2);

        // It rewrites the notes: the old sound goes on until the new one is there; the rest is not reloaded.
        s.handle(Msg::Event(Event::Song(with("2.wav"))));
        assert!(s.lanes[0].loaded.is_some() && s.lanes[1].loaded.is_none() && s.mix == Mix::Stems);
        load(&mut s);
        assert!(!s.lanes_changed);
        s.toggle_mute(1);
        assert!(s.song().unwrap().midi[0].mix.mute);

        s.handle(Msg::Event(Event::Song(Song { audio: dir.join("a.wav"), ..song("a") })));
        assert!(s.lanes.is_empty() && s.mix == Mix::Full && s.audio.as_ref().unwrap().tracks_loaded() == 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn song_with_notes(id: &str) -> Song {
        Song { duration_secs: 10.0, midi: vec![MidiTrack { id: "m".into(), name: "lead".into(), program: 0, drums: false, synth: None, kit: None,
            notes: vec![Note { start: 0.0, duration: 1.0, pitch: 60, velocity: 100 }], path: "/nonexistent.wav".into(), mix: Default::default() }], ..song(id) }
    }

    #[test]
    fn notes_are_not_lost_when_the_editor_closes_or_a_save_fails() {
        let mut s = State::new();
        s.songs = vec![song_with_notes("a"), song("b")];
        s.select("a".into());
        s.open_editor("m", false);
        let delete = |e: &mut editor::Editor| { e.selected = Some(0); e.delete_selected(); };
        let pitch = |s: &State| s.editor.as_ref().unwrap().notes.iter().map(|n| n.pitch).collect::<Vec<_>>();
        s.edit(delete);
        s.save_editor();
        // Refused: ours stays, whatever the server still has, and goes with the next save.
        s.handle(Msg::EditorSaved("m".into(), Err("offline".into())));
        s.handle(Msg::Event(Event::Song(song_with_notes("a"))));
        assert!(pitch(&s).is_empty() && s.editor.as_ref().unwrap().unsaved());

        // Another change while a save is under way, then on to another song.
        s.save_editor();
        s.edit(|e| { e.undo(); e.set_program(33); });
        s.select("b".into());
        assert!(s.editor.is_none() && s.closing.len() == 1);
        s.handle(Msg::EditorSaved("m".into(), Ok(())));
        assert!(s.closing[0].saving, "the last change follows");
        // Back before it has arrived: the same editor.
        s.select("a".into());
        s.open_editor("m", false);
        assert!(s.closing.is_empty() && pitch(&s) == [60]);
        s.close_editor();
        s.handle(Msg::EditorSaved("m".into(), Ok(())));
        assert!(s.closing.is_empty());
    }

    #[test]
    fn keys_during_a_drag_and_very_short_songs_do_no_harm() {
        let mut s = State::new();
        s.songs = vec![song_with_notes("a"), Song { duration_secs: 0.0, ..song("empty") },
            Song { duration_secs: 0.6, beats: Some(Beats { bpm: 60.0, first: 0.3, per_bar: 4 }), ..song("short") }];
        s.select("a".into());
        s.toggle_mute(7);
        s.toggle_solo(7);
        for id in ["empty", "short"] {
            s.select(id.into());
            s.drag_loop(0.1, 0.9, true);
        }
        let (from, to) = s.loop_range.unwrap();
        assert!((from - 0.06).abs() < 1e-6 && (to - 0.54).abs() < 1e-6, "less than a beat: as it was dragged");
    }

    #[test]
    fn effects_are_opened_changed_and_compared() {
        let mut s = State::new();
        s.songs = vec![split_song("a"), song("b")];
        s.select("a".into());
        let mut rt = Runtime::new(s, view::view, (1400.0, 1000.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.click("fx/1");
        rt.frame(0.1);
        assert_eq!(rt.state.fx_open.as_deref(), Some("bass"));
        assert_eq!(rt.state.view().track.as_deref(), Some("bass"), "an agent knows");
        rt.click("fx-preset/tight bass");
        rt.frame(0.2);
        assert_eq!(rt.state.song().unwrap().tracks[1].mix.fx, Fx::preset("tight bass").unwrap());
        rt.click("fx-bypass");
        rt.frame(0.3);
        assert!(rt.state.fx_bypass && rt.state.lanes[1].mix.fx.is_heard(), "comparing changes nothing");
        // The middle of a slider: 0 dB.
        rt.click("fx-k/low");
        rt.frame(0.4);
        assert!(!rt.state.fx_bypass && rt.state.lanes[1].mix.fx.low == 0.0);
        rt.click("fx-reset");
        rt.frame(0.5);
        assert!(!rt.state.song().unwrap().is_mixed());
        rt.click("fx-close");
        rt.frame(0.6);
        // A song that is not split: effects on all of it.
        rt.state.select("b".into());
        rt.frame(0.7);
        assert!(rt.state.lanes.is_empty());
        rt.click("fx-whole");
        rt.frame(0.8);
        rt.click("fx-preset/old cassette");
        rt.frame(0.9);
        rt.click("fx-close");
        rt.frame(1.0);
        assert!(rt.state.song().unwrap().master.fx.is_heard() && rt.state.lanes.len() == 1, "it plays through its fader now");
        // A curve: opened, drawn, a point taken away again.
        rt.click("auto/0");
        rt.frame(1.1);
        rt.click("curve-p/high_cut");
        rt.frame(1.2);
        rt.click("curve");
        rt.frame(1.3);
        let s = rt.state.song().unwrap();
        assert_eq!((s.automation.len(), s.automation[0].param.as_str(), s.automation[0].points.len()), (1, "high_cut", 1));
        let (beat, hz) = s.automation[0].points[0];
        assert!((beat - 1.0).abs() < 0.6 && (1300.0..1500.0).contains(&hz), "the middle: {beat} {hz}");
        rt.click("curve-clear");
        rt.frame(1.4);
        assert!(rt.state.song().unwrap().automation.is_empty());
    }

    #[test]
    fn sections_are_selected_named_and_rearranged() {
        let mut s = State::new();
        let section = |name: &str, bar| Section { name: name.into(), bar, bars: 4 };
        s.songs = vec![Song { duration_secs: 24.0, beats: Some(Beats { bpm: 120.0, first: 0.0, per_bar: 4 }), sections: vec![section("Intro", 0), section("Verse", 4), section("Chorus", 8)], ..split_song("a") }];
        s.select("a".into());
        let mut rt = Runtime::new(s, view::view, (1400.0, 1000.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.click("section/1");
        rt.frame(0.1);
        assert_eq!((rt.state.section, rt.state.loop_range), (Some(1), Some((8.0, 16.0))), "selected: it loops");
        rt.click("section-name/Bridge");
        rt.frame(0.2);
        assert_eq!(rt.state.song().unwrap().sections[1].name, "Bridge");
        rt.click("section-join");
        rt.frame(0.3);
        assert_eq!(rt.state.song().unwrap().sections.iter().map(|s| (s.name.as_str(), s.bars)).collect::<Vec<_>>(), [("Intro", 4), ("Bridge", 8)]);
        // Intro, Bridge → Bridge, Intro, Intro.
        rt.click("arrange");
        rt.frame(0.4);
        rt.click("arr-right");
        rt.frame(0.5);
        rt.click("arr-twice");
        rt.frame(0.6);
        assert_eq!(rt.state.arrange, Some(vec![1, 0, 0]));
        rt.click("arr/0");
        rt.frame(0.7);
        rt.click("arr-remove");
        rt.frame(0.8);
        assert_eq!(rt.state.arrange, Some(vec![0, 0]));
        // The game panel: a track changes its layer, and levels are heard.
        rt.click("arr-close");
        rt.frame(0.9);
        rt.click("game");
        rt.frame(1.0);
        rt.click("game-l/drums/1");
        rt.frame(1.1);
        assert_eq!(rt.state.song().unwrap().game_mix().levels["drums"], 1);
        rt.click("game-hear/1");
        rt.frame(1.2);
        assert_eq!(rt.state.view().game_level, Some(1));
        rt.click("game-close");
        rt.frame(1.3);
        assert_eq!(rt.state.view().game_level, None);
    }

    #[test]
    fn follows_an_agent_and_tells_what_is_open() {
        let mut s = State::new();
        s.audio = Some(audio::Audio::silent());
        s.songs = vec![split_song("a"), Song { midi: vec![MidiTrack { id: "m".into(), name: "lead".into(), program: 0, drums: false, synth: None, kit: None,
            notes: vec![Note { start: 0.0, duration: 1.0, pitch: 60, velocity: 100 }], path: "/nonexistent.wav".into(), mix: Default::default() }], ..song("b") }];
        s.select("a".into());
        s.follow(AppCommand::Show { song_id: "b".into(), track: Some("m".into()), sound: true, effects: false });
        let v = s.view();
        assert_eq!((v.song_id.as_deref(), v.track.as_deref(), v.bars), (Some("b"), Some("lead"), Some((1, 4))));
        s.edit(|e| e.selected = Some(0));
        assert_eq!(s.view().note.unwrap().pitch, 60);
        // Asked to play before the audio is there: it waits, then starts where it was told.
        s.follow(AppCommand::Loop { song_id: "b".into(), range: Some((0.01, 0.02)) });
        s.follow(AppCommand::Play { song_id: "b".into(), from: Some(0.01), original: None });
        assert!(!s.playing && s.play_when_ready);
        s.full = Some(Loaded { data: Arc::new(vec![0; 9600]), peaks: Arc::new(vec![]) });
        s.refresh_mix();
        assert!(s.playing && s.view().position == 0.01 && s.view().loop_range == Some((0.01, 0.02)));
        s.follow(AppCommand::Pause);
        assert!(!s.view().playing);
        s.handle(Msg::Event(Event::Agent(AgentChange { song_id: "b".into(), what: "sound of lead".into(), undone: false })));
        let mut rt = Runtime::new(s, view::view, (1400.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.click("agent-hide");
        rt.frame(0.1);
        assert!(rt.state.agent.is_none());
    }

    #[test]
    fn renames_and_deletes_with_a_confirmation() {
        let mut s = State::new();
        s.songs = vec![split_song("a"), song("b")];
        s.select("a".into());
        let mut rt = Runtime::new(s, view::view, (1400.0, 900.0), Env::new(true, 1.0));
        rt.on_key = Some(on_key);
        rt.frame(0.0);
        rt.click("rename");
        rt.frame(0.1);
        rt.frame(0.2);
        rt.key(KeyEvent { key: Key::Text("!".into()), mods: Mods::default() });
        rt.frame(0.3);
        assert!(rt.state.title_edit.text.contains('!'), "the field has the keyboard: {:?}", rt.state.title_edit.text);
        rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
        rt.frame(0.4);
        assert!(!rt.state.renaming);

        rt.click("delete");
        rt.frame(0.5);
        assert!(rt.state.confirm_delete);
        rt.click("delete-no");
        rt.frame(0.6);
        assert!(!rt.state.confirm_delete);
        rt.state.handle(Msg::Event(Event::SongDeleted { id: "a".into() }));
        assert!(rt.state.sel.is_none() && rt.state.lanes.is_empty() && rt.state.songs.len() == 1);
        rt.frame(0.7);
    }

    #[test]
    fn loops_snap_to_beats() {
        let mut s = State::new();
        // 2 beats a second, bars on 0.5, 2.5, …
        s.songs = vec![Song { duration_secs: 100.0, beats: Some(Beats { bpm: 120.0, first: 0.5, per_bar: 4 }), ..split_song("a") }];
        s.select("a".into());
        s.drag_loop(0.2012, 0.1013, false);
        assert_eq!(s.loop_range, Some((10.0, 20.0)));
        s.drag_loop(0.99, 1.0, true);
        assert_eq!(s.loop_range, Some((99.0, 100.0)));
        s.drag_loop(0.5, 0.505, true);
        assert_eq!(s.loop_range, Some((50.0, 50.5)), "at least a beat");
        s.snap = false;
        s.drag_loop(0.1013, 0.2012, true);
        assert!((s.loop_range.unwrap().0 - 10.13).abs() < 1e-3);
        s.drag_loop(0.3, 0.3, true);
        assert_eq!(s.loop_range, None, "a click removes it");
        s.shift_bars(-1.0);
        assert_eq!(s.song().unwrap().beats.unwrap().first, 0.0);
        s.shift_bars(-1.0);
        assert_eq!(s.song().unwrap().beats.unwrap().first, 1.5);
    }

    #[test]
    fn export_format_and_pan_react_to_the_mouse() {
        let mut s = State::new();
        s.songs = vec![split_song("a")];
        s.select("a".into());
        let mut rt = Runtime::new(s, view::view, (1400.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.click("export-open");
        rt.frame(0.1);
        rt.click("fmt/wav");
        rt.frame(0.2);
        assert_eq!(rt.state.export_format, ExportFormat::Wav);
        // A click in the middle of the pan slider is the centre; the fader's middle is not 100 %.
        rt.state.change_mix(0, |m| m.pan = 1.0);
        rt.frame(0.3);
        rt.click("pan/0");
        rt.click("vol/0");
        rt.frame(0.4);
        assert_eq!(rt.state.lanes[0].mix, TrackMix { volume: 0.75, ..Default::default() });
    }

    #[test]
    fn export_result_stays_with_its_song() {
        let mut s = State::new();
        s.songs = vec![song("a"), song("b")];
        s.select("a".into());
        s.handle(Msg::Exported("a".into(), Err("disk full".into())));
        assert!(s.export_msg.is_some());
        s.select("b".into());
        assert!(s.export_msg.is_none());
        s.handle(Msg::Exported("a".into(), Err("late".into())));
        assert!(s.export_msg.is_none());
    }
}
