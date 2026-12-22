//! The note editor and drum machine of one MIDI track: what they do (here) and how they look.
//! The editor holds its own copy of the notes and the sound; changes are saved a moment later, and
//! the server plays the track again.
use crate::view::{btn, chip, label, small};
use crate::{api, State, HEADER_W};
use rune::tok::{self, type_};
use rune::{Color, Drag, El, LineCap, Phase, Shape, Tx, canvas, canvas_live, col, el, row, text};
use studio_core::sound::{DRUM_PIECES, Param, drum_piece};
use studio_core::*;

/// Rows of the note grid: two octaves and the next note.
pub const ROWS: i32 = 25;
const ROW_H: f32 = 12.0;
const STEP_H: f32 = 22.0;
/// Steps per beat of the drum grid.
const STEPS: f64 = 4.0;
/// Hit strengths offered.
const SOFT: u8 = 60;
const NORMAL: u8 = 95;
const HARD: u8 = 125;

#[derive(Debug, Clone, PartialEq)]
enum Gesture {
    None,
    /// Notes as they were when the drag began.
    Move { i: usize, from: Note },
    Stretch { i: usize },
    /// Drum steps are switched on, or off, along the way.
    Paint { on: bool },
}

pub struct Editor {
    /// Id of the song.
    pub song: String,
    pub track: String,
    pub name: String,
    pub drums: bool,
    pub notes: Vec<Note>,
    pub synth: Patch,
    pub kit: DrumKit,
    grid: Beats,
    song_secs: f64,
    /// First bar shown, and how many.
    pub bar: i64,
    pub bars: i64,
    /// Lowest pitch shown.
    pub low: i32,
    pub selected: Option<usize>,
    /// The drum piece whose sound is shown.
    pub piece: &'static str,
    pub velocity: u8,
    /// Beats new and moved notes stick to; 0 = free.
    pub snap: f64,
    length: f64,
    gesture: Gesture,
    undo: Vec<Vec<Note>>,
    redo: Vec<Vec<Note>>,
    pub show_sound: bool,
    pub notes_changed: bool,
    pub sound_changed: bool,
    /// A General MIDI program was chosen and is not sent yet.
    program: Option<u8>,
    /// A save is under way: what the server says meanwhile is older than what we have.
    pub saving: bool,
    /// What that save holds: (notes, sound, program).
    sent: (bool, bool, Option<u8>),
    /// Something to hear at once: this note with the current sound.
    pub audition: Option<(u8, u8)>,
}

impl Editor {
    pub fn new(song: &Song, m: &MidiTrack, at_secs: f64) -> Editor {
        let grid = song.grid();
        let mut e = Editor {
            song: song.id.clone(), track: m.id.clone(), name: m.name.clone(), drums: m.drums, notes: m.notes.clone(),
            synth: m.synth.clone().unwrap_or_else(|| Patch::for_program(m.program)), kit: m.kit.clone().unwrap_or_default(),
            grid, song_secs: song.duration_secs,
            bar: ((grid.at(at_secs) / grid.per_bar as f64).floor() as i64).max(0), bars: if m.drums { 2 } else { 4 }, low: 48,
            selected: None, piece: "kick", velocity: NORMAL, snap: 0.25, length: 1.0, gesture: Gesture::None,
            undo: vec![], redo: vec![], show_sound: false, notes_changed: false, sound_changed: false, program: None, saving: false, sent: (false, false, None), audition: None,
        };
        // Where the notes are.
        let mut pitches: Vec<i32> = m.notes.iter().map(|n| n.pitch as i32).collect();
        pitches.sort_unstable();
        if let Some(middle) = pitches.get(pitches.len() / 2) { e.low = (middle - ROWS / 2).clamp(0, 127 - ROWS + 1); }
        e
    }

    /// The server's version of the track, unless ours is newer.
    pub fn sync(&mut self, song: &Song, m: &MidiTrack) {
        if self.unsaved() || self.gesture != Gesture::None { return; }
        (self.grid, self.song_secs, self.name) = (song.grid(), song.duration_secs, m.name.clone());
        if self.notes != m.notes {
            self.notes = m.notes.clone();
            self.selected = None;
        }
        self.synth = m.synth.clone().unwrap_or_else(|| Patch::for_program(m.program));
        self.kit = m.kit.clone().unwrap_or_default();
    }

    /// There are changes to send.
    fn dirty(&self) -> bool { self.notes_changed || self.sound_changed || self.program.is_some() }
    /// The server does not have everything yet.
    pub fn unsaved(&self) -> bool { self.dirty() || self.saving }

    fn per_bar(&self) -> f64 { self.grid.per_bar as f64 }
    fn from(&self) -> f64 { self.bar as f64 * self.per_bar() }
    fn beats(&self) -> f64 { self.bars as f64 * self.per_bar() }
    /// What is shown, in seconds.
    pub fn view_secs(&self) -> (f64, f64) { (self.grid.secs(self.from()), self.grid.secs(self.from() + self.beats())) }

    fn last_bar(&self) -> i64 { (self.grid.at(self.song_secs) / self.per_bar()).ceil() as i64 - 1 }
    fn first_bar(&self) -> i64 { (self.grid.at(0.0) / self.per_bar()).floor() as i64 }
    pub fn go(&mut self, bar: i64) { self.bar = bar.min(self.last_bar()).max(self.first_bar()); }
    /// Turn the page so that `secs` shows.
    pub fn show_time(&mut self, secs: f64) {
        let bar = (self.grid.at(secs) / self.per_bar()).floor() as i64;
        if !(self.bar..self.bar + self.bars).contains(&bar) { self.go(bar); }
    }

    /// Before the notes change as a whole. A drag that is under way ends: its note may be gone, or be another.
    fn remember(&mut self) {
        self.gesture = Gesture::None;
        self.undo.push(self.notes.clone());
        if self.undo.len() > 200 { self.undo.remove(0); }
        self.redo.clear();
    }
    pub fn undo(&mut self) { self.step(true); }
    pub fn redo(&mut self) { self.step(false); }
    fn step(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let Some(notes) = from.pop() else { return };
        to.push(std::mem::replace(&mut self.notes, notes));
        self.selected = None;
        self.gesture = Gesture::None;
        self.notes_changed = true;
    }

    fn snapped(&self, beat: f64) -> f64 { if self.snap > 0.0 { (beat / self.snap).round() * self.snap } else { beat } }

    pub fn delete_selected(&mut self) {
        let Some(i) = self.selected.take().filter(|i| *i < self.notes.len()) else { return };
        self.remember();
        self.notes.remove(i);
        self.notes_changed = true;
    }

    /// The strength of the selected note, and of the next ones.
    pub fn set_velocity(&mut self, v: u8) {
        self.velocity = v;
        if let Some(i) = self.selected && self.notes.get(i).is_some_and(|n| n.velocity != v) {
            self.remember();
            self.notes[i].velocity = v;
            self.notes_changed = true;
        }
    }

    /// Put every note on the grid: tidies up what was taken from a stem.
    pub fn quantize(&mut self) {
        if self.snap <= 0.0 { return; }
        self.remember();
        for i in 0..self.notes.len() {
            let n = self.notes[i];
            self.notes[i].start = self.snapped(n.start);
            self.notes[i].duration = self.snapped(n.duration).max(self.snap);
        }
        // Notes that landed on each other become one.
        self.notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)).then(b.duration.total_cmp(&a.duration)));
        self.notes.dedup_by(|b, a| a.pitch == b.pitch && (a.start - b.start).abs() < 1e-6);
        self.selected = None;
        self.notes_changed = true;
    }

    /// Copy the bars shown over the next ones, and go there.
    pub fn repeat(&mut self) {
        let (from, len) = (self.from(), self.beats());
        if self.bar + self.bars > self.last_bar() { return; }
        self.remember();
        let shown: Vec<Note> = self.notes.iter().filter(|n| (from..from + len).contains(&(n.start + 1e-6))).copied().collect();
        self.notes.retain(|n| !(from + len..from + 2.0 * len).contains(&(n.start + 1e-6)));
        self.notes.extend(shown.into_iter().map(|n| Note { start: n.start + len, ..n }));
        self.selected = None;
        self.notes_changed = true;
        self.go(self.bar + self.bars);
    }

    pub fn clear_shown(&mut self) {
        let shown = self.from()..self.from() + self.beats();
        self.remember();
        self.notes.retain(|n| !shown.contains(&(n.start + 1e-6)));
        self.selected = None;
        self.notes_changed = true;
    }

    /// A drag over the note grid; `x`, `y` are fractions of it.
    pub fn drag_notes(&mut self, phase: Phase, x: f32, y: f32) {
        let beat = self.from() + x as f64 * self.beats();
        let pitch = (self.low + ROWS - 1 - (y * ROWS as f32).floor() as i32).clamp(0, 127) as u8;
        match phase {
            Phase::Down => {
                // The end of a note is a handle, at most a third of it.
                let handle = self.beats() * 0.008;
                let hit = self.notes.iter().rposition(|n| n.pitch == pitch && (n.start..n.start + n.duration).contains(&beat));
                self.remember();
                if let Some(i) = hit {
                    let n = self.notes[i];
                    self.velocity = n.velocity;
                    self.gesture = if n.start + n.duration - beat < handle.min(n.duration / 3.0) { Gesture::Stretch { i } }
                        else { Gesture::Move { i, from: Note { start: n.start - beat, ..n } } };
                    self.selected = Some(i);
                } else {
                    let start = if self.snap > 0.0 { (beat / self.snap).floor() * self.snap } else { beat };
                    self.notes.push(Note { start, duration: self.length, pitch, velocity: self.velocity });
                    self.selected = Some(self.notes.len() - 1);
                    // Keep dragging to set its length.
                    self.gesture = Gesture::Stretch { i: self.notes.len() - 1 };
                    self.notes_changed = true;
                }
                self.audition = Some((pitch, self.velocity));
            }
            Phase::Move | Phase::Up => {
                match self.gesture.clone() {
                    Gesture::Move { i, .. } | Gesture::Stretch { i } if i >= self.notes.len() => {}
                    Gesture::Move { i, from } => {
                        let start = self.snapped(from.start + beat);
                        let n = &mut self.notes[i];
                        if n.pitch != pitch { self.audition = Some((pitch, n.velocity)); }
                        if (n.start, n.pitch) != (start, pitch) { (n.start, n.pitch, self.notes_changed) = (start, pitch, true); }
                    }
                    Gesture::Stretch { i } => {
                        let shortest = if self.snap > 0.0 { self.snap } else { 0.05 };
                        let end = if self.snap > 0.0 { (beat / self.snap).ceil() * self.snap } else { beat };
                        let duration = (end - self.notes[i].start).max(shortest);
                        // A plain click keeps the length of the note before.
                        let moved = (duration - self.notes[i].duration).abs() > 1e-6 && (x - self.down_x()).abs() > 0.004;
                        if moved { self.notes[i].duration = duration; self.length = duration; self.notes_changed = true; }
                    }
                    _ => {}
                }
                if phase == Phase::Up {
                    self.gesture = Gesture::None;
                    // Nothing happened: nothing to undo.
                    if self.undo.last() == Some(&self.notes) { self.undo.pop(); }
                }
            }
        }
        if phase == Phase::Down { DOWN_X.set(x); }
    }
    fn down_x(&self) -> f32 { DOWN_X.get() }

    /// The notes of a drum step: those nearest to it.
    fn in_step(n: &Note, piece: u8, step: i64) -> bool { drum_piece(n.pitch) == piece && (n.start * STEPS).round() as i64 == step }

    /// A drag over the drum grid switches the steps it passes on, or off if it began on one that was.
    pub fn drag_steps(&mut self, phase: Phase, x: f32, y: f32) {
        if phase == Phase::Up {
            self.gesture = Gesture::None;
            return;
        }
        let (piece, name) = DRUM_PIECES[((y * DRUM_PIECES.len() as f32) as usize).min(DRUM_PIECES.len() - 1)];
        let step = ((self.from() + x.clamp(0.0, 0.9999) as f64 * self.beats()) * STEPS + 1e-6).floor() as i64;
        let was = self.notes.iter().any(|n| Self::in_step(n, piece, step));
        if phase == Phase::Down {
            self.remember();
            self.gesture = Gesture::Paint { on: !was };
            self.piece = name;
        }
        let Gesture::Paint { on } = self.gesture else { return };
        if on == was { return; }
        if on {
            self.notes.push(Note { start: step as f64 / STEPS, duration: 1.0 / STEPS, pitch: piece, velocity: self.velocity });
            self.audition = Some((piece, self.velocity));
        } else {
            self.notes.retain(|n| !Self::in_step(n, piece, step));
        }
        self.notes_changed = true;
    }

    pub fn to_save(&mut self) -> Option<MidiEdit> {
        if self.saving || !self.dirty() { return None; }
        // A sound that was shaped after the program was chosen takes its place.
        let program = self.program.take().filter(|_| !self.sound_changed);
        let edit = MidiEdit {
            program,
            notes: self.notes_changed.then(|| self.notes.clone()),
            synth: (self.sound_changed && !self.drums).then(|| self.synth.clone()),
            kit: (self.sound_changed && self.drums).then(|| self.kit.clone()),
            ..Default::default()
        };
        self.sent = (self.notes_changed, self.sound_changed, program);
        (self.notes_changed, self.sound_changed, self.saving) = (false, false, true);
        Some(edit)
    }

    /// The save has ended. If it failed, what it held is still to be saved.
    fn saved(&mut self, ok: bool) {
        self.saving = false;
        let (notes, sound, program) = std::mem::take(&mut self.sent);
        if ok { return; }
        self.notes_changed |= notes;
        // Not over what was chosen since.
        if self.program.is_none() {
            if !self.sound_changed { self.program = program; }
            self.sound_changed |= sound;
        }
    }

    /// Play with a sampled instrument: takes the place of the sound.
    pub fn set_program(&mut self, program: u8) { (self.program, self.sound_changed) = (Some(program), false); }
}

thread_local! {
    /// Where the current drag began: there is one pointer.
    static DOWN_X: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

/// One note with the editor's sound, for the player's preview.
pub fn preview(e: &Editor, pitch: u8, velocity: u8) -> impl FnOnce() -> Vec<i16> + Send + 'static {
    let (drums, synth, kit, beat) = (e.drums, e.synth.clone(), e.kit.clone(), 60.0 / e.grid.bpm);
    move || {
        let note = [studio_synth::Played { start: 0.0, end: 0.35, pitch, velocity }];
        let audio = if drums { studio_synth::drums(&note, &kit, &studio_synth::samples::bank(&kit), 1.5) } else { studio_synth::synth(&note, &synth, beat, 1.5) };
        audio.iter().flatten().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16).collect()
    }
}

impl State {
    pub fn open_editor(&mut self, midi_id: &str, sound: bool) {
        self.close_editor();
        self.close_effects();
        let at = self.audio.as_ref().map_or(0.0, |a| a.sh.pos_secs());
        let Some(song) = self.song() else { return };
        let Some(m) = song.midi.iter().find(|m| m.id == midi_id) else { return };
        // Closed a moment ago, and not everything has arrived: that one goes on.
        let closed = self.closing.iter().position(|e| e.song == song.id && e.track == m.id);
        log!("editor opened: {} ({} notes){}", m.name, m.notes.len(), if closed.is_some() { ", with unsaved changes" } else { "" });
        let mut e = Editor::new(song, m, at);
        if let Some(i) = closed { e = self.closing.remove(i); }
        e.show_sound = sound;
        self.editor = Some(e);
        self.save_editor();
        self.editor_moved();
    }

    pub fn close_editor(&mut self) {
        // Not only closes: what was changed in the last moment is saved, now or after the save under way.
        self.save_editor();
        self.closing.extend(self.editor.take().filter(|e| e.unsaved()));
        self.editor_moved();
    }

    /// Tell the playhead thread what the editor shows.
    fn editor_moved(&self) {
        let (from, to) = self.editor.as_ref().map_or((0.0, 0.0), |e| e.view_secs());
        self.editor_view[0].store(from.to_bits(), std::sync::atomic::Ordering::Relaxed);
        self.editor_view[1].store(to.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }

    /// Change something in the editor, then do what follows: hear it, save it, move the playhead.
    pub fn edit(&mut self, f: impl FnOnce(&mut Editor)) {
        let Some(e) = &mut self.editor else { return };
        f(e);
        if let Some((pitch, velocity)) = e.audition.take()
            && let Some(a) = self.audio.clone()
        {
            let play = preview(e, pitch, velocity);
            std::thread::spawn(move || a.preview(play()));
        }
        self.editor_moved();
        let e = self.editor.as_ref().unwrap();
        if e.dirty() && !self.editor_save_due && !self.mock {
            self.editor_save_due = true;
            let inbox = self.inbox.clone();
            std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(400)); inbox.push(api::Msg::SaveEditor); });
        }
    }

    /// Send what is not saved yet, of the open editor and of closed ones.
    pub fn save_editor(&mut self) {
        self.editor_save_due = false;
        for e in self.editor.iter_mut().chain(&mut self.closing) {
            if let Some(edit) = e.to_save() { api::save_midi(&self.inbox, &e.song, &e.track, edit); }
        }
    }

    /// The server has the changes, or not: then they stay here, and go with the next change or when the
    /// server is back.
    pub fn editor_saved(&mut self, track: &str, res: Result<(), String>) {
        if let Err(e) = &res { self.notice = format!("saving the notes failed: {e}"); log!("notice: {}", self.notice); }
        let Some(e) = self.editor.iter_mut().chain(&mut self.closing).find(|e| e.track == track && e.saving) else {
            // Its track is gone.
            self.export_if_saved();
            return;
        };
        e.saved(res.is_ok());
        let song = e.song.clone();
        match res {
            // Changed meanwhile.
            Ok(()) => self.save_editor(),
            Err(why) => self.export_failed(Some(&song), &why),
        }
        // Changes of a track that is gone have nowhere to go.
        let there = |e: &Editor| self.songs.iter().any(|s| s.id == e.song && s.midi.iter().any(|m| m.id == e.track));
        self.closing.retain(|e| e.unsaved() && there(e));
        self.sync_editor();
        self.export_if_saved();
    }

    /// After the song changed: show the server's notes, or close if the track is gone.
    pub fn sync_editor(&mut self) {
        let Some(id) = self.editor.as_ref().map(|e| e.track.clone()) else { return };
        let song = self.sel.as_ref().and_then(|id| self.songs.iter().find(|s| &s.id == id));
        match song.and_then(|s| Some((s, s.midi.iter().find(|m| m.id == id)?))) {
            Some((s, m)) => self.editor.as_mut().unwrap().sync(s, m),
            None => { self.editor = None; self.export_if_saved(); }
        }
        self.editor_moved();
    }

    pub fn new_midi(&mut self, drums: bool) {
        let Some(id) = &self.sel else { return };
        log!("new {} track", if drums { "drum" } else { "synth" });
        let edit = MidiEdit {
            name: Some(if drums { "beat" } else { "synth" }.into()), drums: Some(drums), notes: Some(vec![]),
            synth: (!drums).then(|| Patch::preset("keys").unwrap()), kit: drums.then(DrumKit::default), ..Default::default()
        };
        api::add_midi(&self.inbox, id, edit);
    }

    pub fn midi_added(&mut self, song: Song) {
        let Some(id) = song.midi.last().map(|m| m.id.clone()) else { return };
        let selected = self.sel.as_deref() == Some(&song.id);
        // The event with this song may come before or after this answer.
        self.on_song_event(song);
        if selected { self.open_editor(&id, false); }
    }
}

// ---- Looks ----

const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
fn black(pitch: i32) -> bool { NAMES[(pitch.rem_euclid(12)) as usize].contains('#') }

pub fn panel(s: &State, song: &Song, e: &Editor, color: Color) -> El {
    let t = tok::theme(true);
    let act = |b: El, f: fn(&mut Editor)| b.on_press(move |s: &mut State| s.edit(f));
    let mut head = row().gap(6.0).items_center()
        .child(text(if e.drums { format!("Drum machine · {}", e.name) } else { format!("Notes · {}", e.name) }).font(type_::BODY).color(color))
        .child(el().w(8.0))
        .child(act(btn("ed-undo".into(), "Undo").px(8.0), Editor::undo))
        .child(act(btn("ed-redo".into(), "Redo").px(8.0), Editor::redo))
        .child(el().w(8.0));
    for (name, v) in [("soft", SOFT), ("normal", NORMAL), ("hard", HARD)] {
        let nearest = [SOFT, NORMAL, HARD].into_iter().min_by_key(|x| x.abs_diff(e.velocity)) == Some(v);
        head = head.child(chip(format!("ed-vel/{name}"), name, nearest).on_press(move |s: &mut State| s.edit(|e| e.set_velocity(v))));
    }
    head = head.child(el().w(8.0));
    if !e.drums {
        let snap = match e.snap { 0.0 => "off".to_string(), x => format!("1/{}", (4.0 / x) as i32) };
        head = head.child(act(btn("ed-snap".into(), &format!("Snap {snap}")).px(8.0), |e| {
            e.snap = match e.snap { 1.0 => 0.5, 0.5 => 0.25, 0.25 => 0.125, 0.125 => 0.0, _ => 1.0 };
        }))
            .child(act(btn("ed-del".into(), "Delete note").px(8.0), Editor::delete_selected));
    }
    head = head.child(act(btn("ed-quantize".into(), "Tidy up").px(8.0), Editor::quantize)).child(act(btn("ed-repeat".into(), "Repeat bars →").px(8.0), Editor::repeat))
        .child(act(btn("ed-clear".into(), "Clear bars").px(8.0), Editor::clear_shown))
        .child(el().grow(1.0))
        .child(act(chip("ed-sound".into(), "Sound", e.show_sound), |e| e.show_sound = !e.show_sound))
        .child(btn("ed-close".into(), "Done").on_press(|s: &mut State| s.close_editor()));

    // Which bars: numbers over the grid.
    let mut bars = row().grow(1.0).w(0.0).h(18.0);
    for b in 0..e.bars { bars = bars.child(label(format!("{}", e.bar + b + 1)).grow(1.0).w(0.0).px(3.0)); }
    let nav = row().gap(4.0).h(24.0).items_center()
        .child(row().w(HEADER_W).gap(4.0).items_center()
            .child(act(small("ed-back".into(), "◀"), |e| e.go(e.bar - e.bars)))
            .child(act(small("ed-next".into(), "▶"), |e| e.go(e.bar + e.bars)))
            .child(act(small("ed-in".into(), "+"), |e| e.bars = (e.bars / 2).max(1)))
            .child(act(small("ed-out".into(), "−"), |e| e.bars = (e.bars * 2).min(16)))
            .child(label("bar")))
        .child(bars);

    let (rows, h) = if e.drums { (DRUM_PIECES.len() as f32, STEP_H * DRUM_PIECES.len() as f32) } else { (ROWS as f32, ROW_H * ROWS as f32) };
    let mut keys = col().w(HEADER_W);
    if e.drums {
        for (pitch, name) in DRUM_PIECES {
            keys = keys.child(row().key(format!("ed-piece/{name}")).h(STEP_H).px(8.0).items_center().radius(3.0).cursor(rune::Cursor::Pointer)
                .fill(if e.piece == name { t.hover } else { t.card })
                .on_press(move |s: &mut State| s.edit(|e| { e.piece = name; e.audition = Some((pitch, e.velocity)); }))
                .child(label(name)));
        }
    } else {
        for r in 0..ROWS {
            let pitch = e.low + ROWS - 1 - r;
            let name = if pitch % 12 == 0 { format!("C{}", pitch / 12 - 1) } else { String::new() };
            keys = keys.child(row().key(format!("ed-key/{pitch}")).h(ROW_H).px(6.0).items_center().cursor(rune::Cursor::Pointer)
                .fill(if black(pitch) { t.bg } else { t.card })
                .on_press(move |s: &mut State| s.edit(|e| e.audition = Some((pitch as u8, e.velocity))))
                .child(label(name)));
        }
    }
    let drums = e.drums;
    let grid = el().key("ed-grid").grow(1.0).w(0.0).h(h).fill(t.bg).cursor(rune::Cursor::Crosshair)
        .child(drawing(e, rows, h, color).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)))
        .child(canvas_live(&s.live_editor).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)))
        .on_drag(move |s: &mut State, d: &mut Drag, _: &mut Tx| {
            let (phase, x, y) = (d.phase, d.x / d.w.max(1.0), (d.y / d.h.max(1.0)).clamp(0.0, 0.9999));
            s.edit(|e| if drums { e.drag_steps(phase, x, y) } else { e.drag_notes(phase, x, y) });
        });
    let mut body = row().gap(4.0).child(keys).child(grid);
    if !e.drums {
        body = body.child(col().gap(4.0)
            .child(act(small("ed-up".into(), "▲"), |e| e.low = (e.low + 12).min(127 - ROWS + 1)))
            .child(act(small("ed-down".into(), "▼"), |e| e.low = (e.low - 12).max(0))));
    }
    let hint = if e.drums { "Click or drag over steps to switch them. Click a name to hear it and shape its sound." }
        else { "Click to add a note, drag it to move, drag its end to stretch. Delete removes the selected note." };
    let mut out = col().key("editor").gap(6.0).padding(10.0).radius(6.0).fill(t.card).border(1.0, color.alpha(0.6))
        .child(head).child(nav).child(body).child(label(hint));
    if e.show_sound { out = out.child(sound_panel(s, song, e)); }
    out
}

fn drawing(e: &Editor, rows: f32, h: f32, color: Color) -> El {
    let w = crate::VB_W;
    let x = |beat: f64| ((beat - e.from()) / e.beats()) as f32 * w;
    let row_h = h / rows;
    let mut shape = Shape::new();
    let mut rect = |x0: f32, y0: f32, x1: f32, y1: f32, c: Color| shape = std::mem::take(&mut shape).fill(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], c);
    if !e.drums {
        for r in 0..ROWS { if !black(e.low + ROWS - 1 - r) { rect(0.0, r as f32 * row_h, w, (r + 1) as f32 * row_h - 0.5, Color::WHITE.alpha(0.035)); } }
    }
    // Lines: steps, beats, bars. Fewer when there is no room.
    let per_beat = if e.bars <= 4 { STEPS as i64 } else { 1 };
    for i in 0..=(e.beats() as i64 * per_beat) {
        let beat = i as f64 / per_beat as f64;
        let a = if beat % e.per_bar() == 0.0 { 0.35 } else if i % per_beat == 0 { 0.16 } else { 0.06 };
        let at = beat as f32 / e.beats() as f32 * w;
        rect(at, 0.0, at + 0.8, h, Color::WHITE.alpha(a));
    }
    let shown = e.from()..e.from() + e.beats();
    for (i, n) in e.notes.iter().enumerate() {
        let alpha = 0.4 + 0.6 * n.velocity as f32 / 127.0;
        if e.drums {
            let Some(r) = DRUM_PIECES.iter().position(|(p, _)| *p == drum_piece(n.pitch)) else { continue };
            let start = (n.start * STEPS).round() / STEPS;
            if !shown.contains(&start) { continue; }
            let (x0, x1, y) = (x(start), x(start + 1.0 / STEPS), r as f32 * row_h);
            // Soft hits are smaller too.
            let pad = row_h * 0.28 * (1.0 - n.velocity as f32 / 127.0);
            rect(x0 + 1.5, y + 2.0 + pad, x1 - 0.7, y + row_h - 2.0 - pad, color.alpha(alpha));
        } else {
            let r = e.low + ROWS - 1 - n.pitch as i32;
            if !(0..ROWS).contains(&r) || n.start + n.duration <= shown.start || n.start >= shown.end { continue; }
            let (x0, x1, y) = (x(n.start).max(0.0), x(n.start + n.duration).min(w), r as f32 * row_h);
            if e.selected == Some(i) { rect(x0, y, x1, y + row_h, Color::WHITE); }
            rect(x0 + 0.6, y + 1.0, (x1 - 0.9).max(x0 + 1.0), y + row_h - 1.0, color.alpha(alpha));
        }
    }
    canvas(shape.view_box(w, h))
}

/// A labelled slider for one number of a sound.
fn knob<T>(key: String, p: &'static Param<T>, value: f32, set: impl Fn(&mut Editor, f32) + 'static) -> El {
    knob_with(key, p, value, move |s, v, done| s.edit(|e| {
        set(e, v);
        e.sound_changed = true;
        if done { e.audition = Some(e.sample_note()); }
    }))
}

/// The same for anything: `on` gets the value and whether the drag is over.
pub fn knob_with<T>(key: String, p: &'static Param<T>, value: f32, on: impl Fn(&mut State, f32, bool) + 'static) -> El {
    const W: f32 = 116.0;
    let t = tok::theme(true);
    let shown = if value.abs() >= 100.0 { format!("{value:.0}") } else if value.abs() >= 10.0 { format!("{value:.1}") } else { format!("{value:.2}") };
    col().gap(2.0).w(W)
        .child(row().w(W).child(label(p.key.replace('_', " ")).grow(1.0).w(0.0).truncate()).child(label(shown)))
        .child(el().key(key).label(p.help.to_string()).w(W).h(12.0).radius(3.0).fill(t.control_off).cursor(rune::Cursor::Pointer)
            .child(el().w(W * p.position(value)).h(12.0).radius(3.0).fill(tok::accent(0, true)))
            .on_drag(move |s: &mut State, d: &mut Drag, _: &mut Tx| {
                on(s, p.value(d.x / d.w.max(1.0)), d.phase == Phase::Up);
            }))
}

impl Editor {
    /// What to play to judge the sound.
    fn sample_note(&self) -> (u8, u8) {
        if self.drums { return (DRUM_PIECES.iter().find(|(_, n)| *n == self.piece).map_or(36, |(p, _)| *p), 100); }
        let selected = self.selected.and_then(|i| self.notes.get(i)).map(|n| n.pitch);
        (selected.unwrap_or((self.low + ROWS / 2) as u8), 100)
    }
    /// Play a piece with a sample, or (None) with the built-in sound.
    pub fn use_sample(&mut self, piece: &str, sample: Option<String>) {
        match sample {
            Some(s) => { self.kit.samples.insert(piece.to_string(), s); }
            None => { self.kit.samples.remove(piece); }
        }
        self.sound_changed = true;
        self.audition = Some(self.sample_note());
    }
    fn set_sound(&mut self, synth: Option<Patch>, kit: Option<DrumKit>) {
        if let Some(p) = synth { self.synth = p; }
        if let Some(k) = kit { self.kit = k; }
        self.sound_changed = true;
        self.audition = Some(self.sample_note());
    }
}

/// Knobs in lines of eight.
fn lines(knobs: Vec<El>) -> El {
    let mut out = col().gap(8.0);
    let mut knobs = knobs.into_iter().peekable();
    while knobs.peek().is_some() { out = out.child(row().gap(12.0).children(knobs.by_ref().take(8))); }
    out
}

fn sound_panel(s: &State, song: &Song, e: &Editor) -> El {
    let mut presets = row().gap(6.0).items_center().child(label("Presets").w(60.0));
    let mut out = col().gap(10.0);
    if e.drums {
        for (name, kit) in DrumKit::presets() {
            let on = e.kit == kit;
            presets = presets.child(chip(format!("ed-kit/{name}"), name, on).on_press(move |s: &mut State| s.edit(|e| e.set_sound(None, DrumKit::preset(name)))));
        }
        let piece = e.kit.piece(e.piece);
        let mut knobs: Vec<El> = DrumPiece::PARAMS.iter().map(|p| knob(format!("ed-p/{}", p.key), p, (p.get)(&piece), move |e, v| {
            *(p.get_mut)(e.kit.pieces.entry(e.piece.to_string()).or_default()) = v;
        })).collect();
        out = out.child(presets).child(row().gap(12.0).child(label(e.piece).w(80.0)).children(knobs.drain(..)));
        out = out.child(piece_source(s, song, e));
        out.child(row().gap(12.0).child(label("whole kit").w(80.0)).children(DrumKit::PARAMS.iter().map(|p| {
            knob(format!("ed-k/{}", p.key), p, (p.get)(&e.kit), move |e, v| *(p.get_mut)(&mut e.kit) = v)
        })))
    } else {
        for (name, patch) in Patch::presets() {
            let on = e.synth == patch;
            presets = presets.child(chip(format!("ed-patch/{name}"), name, on).px(6.0).on_press(move |s: &mut State| s.edit(|e| e.set_sound(Patch::preset(name), None))));
        }
        out = out.child(presets);
        let mut waves = row().gap(6.0).items_center();
        for (k, title) in ["Oscillator 1", "Oscillator 2"].into_iter().enumerate() {
            waves = waves.child(label(title).px(4.0));
            for w in Wave::ALL {
                let on = w == if k == 0 { e.synth.wave1 } else { e.synth.wave2 };
                waves = waves.child(chip(format!("ed-w{k}/{}", w.name()), w.name(), on).px(6.0).on_press(move |s: &mut State| s.edit(|e| {
                    let mut p = e.synth.clone();
                    if k == 0 { p.wave1 = w } else { p.wave2 = w }
                    e.set_sound(Some(p), None);
                })));
            }
        }
        out = out.child(waves).child(lines(Patch::PARAMS.iter().map(|p| knob(format!("ed-s/{}", p.key), p, (p.get)(&e.synth), move |e, v| *(p.get_mut)(&mut e.synth) = v)).collect()));
        if s.soundfont {
            let sampled = song.midi.iter().find(|m| m.id == e.track).filter(|m| m.synth.is_none()).map(|m| m.program);
            let mut row = row().gap(4.0).items_center().child(label("Sampled").w(60.0));
            for (program, name) in crate::INSTRUMENTS {
                row = row.child(chip(format!("ed-gm/{program}"), name, sampled == Some(program)).px(5.0).on_press(move |s: &mut State| s.use_program(program)));
            }
            out = out.child(row);
        }
        out
    }
}

/// What a drum piece plays: the built-in sound, a sample, or a new one from a file or the loop.
fn piece_source(s: &State, song: &Song, e: &Editor) -> El {
    let piece = e.piece;
    let now = e.kit.samples.get(piece);
    let mut line = row().gap(5.0).items_center().flex_wrap().child(label("plays").w(80.0))
        .child(chip("ed-smp/built-in".into(), "built-in sound", now.is_none()).px(6.0).on_press(move |s: &mut State| s.edit(|e| e.use_sample(piece, None))));
    for name in &s.samples {
        let n = name.clone();
        line = line.child(chip(format!("ed-smp/{name}"), name, now == Some(name)).px(6.0).on_press(move |s: &mut State| s.edit(|e| e.use_sample(piece, Some(n.clone())))));
    }
    line = line.child(btn("ed-smp-file".into(), "Load a file…").px(6.0).on_press(move |_: &mut State, tx: &mut Tx| {
        let o = rune::FileDialogOptions { title: format!("A sound for the {piece}"), ..Default::default() };
        tx.open_files(o, move |s: &mut State, r, _| match r {
            Ok(Some(files)) => if let Some(f) = files.first() {
                api::add_sample(&s.inbox, NewSample { path: Some(f.clone()), ..Default::default() }, piece);
            },
            Ok(None) => {}
            Err(e) => s.notice = format!("dialog: {e}"),
        });
    }));
    if let Some((from, to)) = s.loop_range.filter(|(a, b)| b - a <= 10.0) {
        line = line.child(label("or the loop of:"));
        for l in song.layers() {
            let (id, track) = (song.id.clone(), l.name);
            line = line.child(btn(format!("ed-cut/{track}"), &track).px(6.0).on_press({
                let track = track.clone();
                move |s: &mut State| api::add_sample(&s.inbox, NewSample { name: format!("{track} {piece}"), song_id: Some(id.clone()), track: Some(track.clone()), range: Some([from, to]), ..Default::default() }, piece)
            }));
        }
    } else {
        line = line.child(label("(loop one hit, with Snap off, to cut it out of the song)"));
    }
    line
}

/// The playhead inside the editor, at a fraction of its width; outside of it, nowhere.
pub fn head_shape(at: f32) -> Shape {
    if !(0.0..=1.0).contains(&at) { return Shape::new().view_box(crate::VB_W, crate::VB_H); }
    let x = at * crate::VB_W;
    Shape::new().line([x, 0.0], [x, crate::VB_H], 1.5, LineCap::Butt, Color::WHITE.alpha(0.9)).view_box(crate::VB_W, crate::VB_H)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(drums: bool, notes: Vec<Note>) -> Editor {
        let m = MidiTrack { id: "m".into(), name: "n".into(), program: 0, drums, synth: None, kit: None, notes, path: Default::default(), mix: Default::default() };
        let song = Song { id: "s".into(), title: String::new(), source: SongSource::Imported { file_name: String::new() }, audio: Default::default(), duration_secs: 32.0,
            tracks: vec![], midi: vec![m.clone()], audio_mix: Default::default(), master: Default::default(), automation: vec![], sections: vec![], sections_by_hand: false, game: None, beats: Some(Beats { bpm: 120.0, first: 0.0, per_bar: 4 }), beats_measured: true, beats_by_hand: false, can_retake: false, created_at: 0 };
        let mut e = Editor::new(&song, &m, 0.0);
        e.low = 48;
        e
    }
    fn note(start: f64, duration: f64, pitch: u8) -> Note { Note { start, duration, pitch, velocity: NORMAL } }
    /// Over 4 bars = 16 beats.
    fn at(beat: f64, pitch: i32) -> (f32, f32) { ((beat / 16.0) as f32, (48 + ROWS - 1 - pitch) as f32 / ROWS as f32 + 0.01) }
    fn drag(e: &mut Editor, from: (f32, f32), to: (f32, f32)) {
        e.drag_notes(Phase::Down, from.0, from.1);
        e.drag_notes(Phase::Move, to.0, to.1);
        e.drag_notes(Phase::Up, to.0, to.1);
    }

    #[test]
    fn notes_are_added_moved_stretched_deleted_and_undone() {
        let mut e = editor(false, vec![]);
        drag(&mut e, at(2.1, 60), at(2.1, 60));
        assert_eq!(e.notes, [note(2.0, 1.0, 60)], "a click: on the grid, a beat long");
        assert_eq!(e.audition, Some((60, NORMAL)));
        drag(&mut e, at(4.0, 62), at(5.9, 62));
        assert_eq!(e.notes[1], note(4.0, 2.0, 62), "a drag sets the length");
        drag(&mut e, at(2.5, 60), at(3.1, 64));
        assert_eq!(e.notes[0], note(2.5, 1.0, 64), "moved, by steps of the grid");
        drag(&mut e, at(3.45, 64), at(4.4, 64));
        assert_eq!(e.notes[0], note(2.5, 2.0, 64), "stretched by its end");
        e.set_velocity(HARD);
        assert_eq!(e.notes[0].velocity, HARD);
        e.delete_selected();
        assert_eq!(e.notes, [note(4.0, 2.0, 62)]);
        // A click on a note only selects it.
        let steps = e.undo.len();
        drag(&mut e, at(5.0, 62), at(5.0, 62));
        assert_eq!((e.undo.len(), e.selected), (steps, Some(0)));
        for _ in 0..20 { e.undo(); }
        assert!(e.notes.is_empty());
        for _ in 0..20 { e.redo(); }
        assert_eq!(e.notes, [note(4.0, 2.0, 62)]);
    }

    #[test]
    fn keys_during_a_drag_end_it() {
        for key in [Editor::delete_selected, Editor::undo, Editor::clear_shown] as [fn(&mut Editor); 3] {
            // Moving a note, and drawing a new one.
            for from in [at(2.5, 60), at(8.0, 64)] {
                let mut e = editor(false, vec![note(2.0, 1.0, 60)]);
                e.drag_notes(Phase::Down, from.0, from.1);
                key(&mut e);
                let notes = e.notes.clone();
                e.drag_notes(Phase::Move, at(5.0, 62).0, at(5.0, 62).1);
                e.drag_notes(Phase::Up, at(5.0, 62).0, at(5.0, 62).1);
                assert_eq!(e.notes, notes);
            }
        }
        let mut e = editor(false, vec![]);
        e.selected = Some(3);
        e.set_velocity(HARD);
    }

    #[test]
    fn a_program_and_a_sound_take_each_others_place() {
        let mut e = editor(false, vec![]);
        e.set_sound(Patch::preset("lead"), None);
        e.set_program(33);
        let edit = e.to_save().unwrap();
        assert!(edit.program == Some(33) && edit.synth.is_none());
        e.set_sound(Patch::preset("lead"), None);
        e.saved(false);
        let edit = e.to_save().unwrap();
        assert!(edit.program.is_none() && edit.synth.is_some(), "the last choice counts, also after a failure");
        // A program chosen while that is sent waits for its turn.
        e.set_program(5);
        assert!(e.to_save().is_none());
        e.saved(true);
        assert_eq!(e.to_save().unwrap().program, Some(5));
    }

    #[test]
    fn drum_steps_switch_and_repeat() {
        let mut e = editor(true, vec![]);
        let step = |i: usize, piece: usize| ((i as f32 + 0.5) / 32.0, (piece as f32 + 0.5) / 12.0);
        // Paint four hats in one drag, over 2 bars.
        let (x, y) = step(0, 4);
        e.drag_steps(Phase::Down, x, y);
        for i in 0..4 { e.drag_steps(Phase::Move, step(i, 4).0, y); }
        e.drag_steps(Phase::Up, x, y);
        assert_eq!(e.notes.iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>(), [(42, 0.0), (42, 0.25), (42, 0.5), (42, 0.75)]);
        e.drag_steps(Phase::Down, step(1, 4).0, y);
        e.drag_steps(Phase::Up, step(1, 4).0, y);
        assert_eq!(e.notes.len(), 3, "a click on a step that is on switches it off");
        e.repeat();
        assert_eq!((e.notes.len(), e.notes[5].start, e.bar), (6, 8.75, 2));
        e.undo();
        assert_eq!(e.notes.len(), 3);
        // A hit off the grid, from a stem, belongs to the nearest step.
        let mut e = editor(true, vec![note(1.03, 0.1, 35)]);
        e.drag_steps(Phase::Down, step(4, 0).0, step(4, 0).1);
        assert!(e.notes.is_empty());
    }

    #[test]
    fn tidies_up_and_keeps_unsaved_changes() {
        let mut e = editor(false, vec![note(0.98, 0.45, 60), note(1.04, 0.2, 60), note(2.6, 0.02, 62)]);
        e.quantize();
        assert_eq!(e.notes, [note(1.0, 0.5, 60), note(2.5, 0.25, 62)]);
        let m = |notes| MidiTrack { id: "m".into(), name: "n".into(), program: 0, drums: false, synth: None, kit: None, notes, path: Default::default(), mix: Default::default() };
        let song = Song { id: "s".into(), title: String::new(), source: SongSource::Imported { file_name: String::new() }, audio: Default::default(), duration_secs: 32.0,
            tracks: vec![], midi: vec![], audio_mix: Default::default(), master: Default::default(), automation: vec![], sections: vec![], sections_by_hand: false, game: None, beats: None, beats_measured: true, beats_by_hand: false, can_retake: false, created_at: 0 };
        e.sync(&song, &m(vec![]));
        assert_eq!(e.notes.len(), 2, "ours is newer");
        assert!(e.to_save().unwrap().synth.is_none(), "only what changed is sent");
        let mut d = editor(true, vec![]);
        d.use_sample("kick", Some("boom".into()));
        assert_eq!(d.to_save().unwrap().kit.unwrap().samples["kick"], "boom");
        d.use_sample("kick", None);
        assert!(d.kit.samples.is_empty());
        e.sync(&song, &m(vec![]));
        assert!(e.notes.len() == 2 && e.to_save().is_none(), "one save at a time");
        // A save that failed: still ours, and sent again.
        e.saved(false);
        e.sync(&song, &m(vec![]));
        assert!(e.notes.len() == 2 && e.to_save().unwrap().notes.is_some());
        e.saved(true);
        e.sync(&song, &m(vec![note(0.0, 1.0, 50)]));
        assert_eq!(e.notes.len(), 1, "an agent's change shows");
    }
}
