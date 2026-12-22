//! Own mixer on cpal. The stream lives on a dedicated thread (cpal streams are not `Send` everywhere).
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Mutex};
use studio_core::{Automation, Beats, TrackMix};
use studio_synth::strip::{Settings, Strip};

pub const MAX_TRACKS: usize = 32;
/// The strip of the whole mix.
pub const MASTER_STRIP: usize = MAX_TRACKS;
const SRC_RATE: f64 = 48_000.0;

pub struct Shared {
    /// Position in source frames (f64 bits).
    pos: AtomicU64,
    pub playing: AtomicBool,
    /// Length in source frames.
    pub len: AtomicU64,
    tracks: Mutex<Vec<Arc<Vec<i16>>>>,
    /// Fader, effects and curves per track, and last of the whole mix; None = as it is. The callback
    /// holds them for a buffer, the UI for an instant.
    strips: [Mutex<Option<Strip>>; MAX_TRACKS + 1],
    /// A single sound over everything, playing or not: samples and position.
    preview: Mutex<Option<(Vec<i16>, usize)>>,
    /// Repeat between these source frames; an end of 0 = off.
    loop_from: AtomicU64,
    loop_to: AtomicU64,
}

impl Shared {
    pub fn pos_frames(&self) -> f64 { f64::from_bits(self.pos.load(Relaxed)) }
    pub fn pos_secs(&self) -> f64 { self.pos_frames() / SRC_RATE }
    pub fn len_secs(&self) -> f64 { self.len.load(Relaxed) as f64 / SRC_RATE }

    /// End of a callback that played from `from` to `to`; `ended`: it ran out of audio. If the
    /// position is no longer `from`, the UI sought meanwhile: the seek wins and playback goes on.
    fn advance(&self, from: u64, to: f64, ended: bool) {
        if self.pos.compare_exchange(from, to.to_bits(), Relaxed, Relaxed).is_ok() && ended {
            self.playing.store(false, Relaxed);
        }
    }
}

#[derive(Clone)]
pub struct Audio { pub sh: Arc<Shared> }

impl Audio {
    fn shared() -> Arc<Shared> {
        Arc::new(Shared {
            pos: AtomicU64::new(0f64.to_bits()),
            playing: AtomicBool::new(false),
            len: AtomicU64::new(0),
            tracks: Mutex::new(Vec::new()),
            preview: Mutex::new(None),
            strips: std::array::from_fn(|_| Mutex::new(None)),
            loop_from: AtomicU64::new(0),
            loop_to: AtomicU64::new(0),
        })
    }

    /// Without a sound card, for tests.
    #[cfg(test)]
    pub fn silent() -> Audio { Audio { sh: Self::shared() } }
    #[cfg(test)]
    pub fn tracks_loaded(&self) -> usize { self.sh.tracks.lock().unwrap().len() }

    /// Opens the default output device. Err(message) if there is none.
    pub fn start() -> Result<Audio, String> {
        let sh = Self::shared();
        if std::env::var("STUDIO_GUI_SILENT").is_ok() {
            // Tests that play: everything runs as usual, but nobody hears it.
            let mut call = cb::<f32>(sh.clone(), SRC_RATE, 2);
            std::thread::spawn(move || {
                let t = cpal::StreamInstant::ZERO;
                let info = cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp { callback: t, playback: t });
                loop {
                    call(&mut [0.0; 960], &info);
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            });
            return Ok(Audio { sh });
        }
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let sh2 = sh.clone();
        std::thread::Builder::new().name("audio".into()).spawn(move || match build(sh2) {
            Ok(stream) => { let _ = tx.send(Ok(())); let _keep = stream; loop { std::thread::park(); } }
            Err(e) => { let _ = tx.send(Err(e)); }
        }).map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())??;
        Ok(Audio { sh })
    }

    /// Replace the mixed tracks (interleaved stereo i16 @ 48 kHz). Keeps the position clamped.
    /// With `keep_pos` the position survives (switching between the mix and the stems).
    pub fn set_tracks(&self, tracks: Vec<Arc<Vec<i16>>>, keep_pos: bool) {
        let len = tracks.iter().map(|t| t.len() / 2).max().unwrap_or(0) as u64;
        // Held until the length and position match the new tracks: the callback is silent meanwhile.
        let mut current = self.sh.tracks.lock().unwrap();
        *current = tracks.into_iter().take(MAX_TRACKS).collect();
        if !keep_pos {
            // Another song: nothing of the last one rings on.
            for c in &self.sh.strips { *c.lock().unwrap() = None; }
        }
        self.sh.len.store(len, Relaxed);
        if keep_pos { self.seek_secs(self.sh.pos_secs()); } else { self.seek_secs(0.0); }
    }
    /// Fader, effects and curves of a track, or of the whole mix (`MASTER_STRIP`). What is still
    /// sounding (echoes, room) goes on when they change.
    pub fn set_strip(&self, i: usize, mix: &TrackMix, heard: bool, curves: &[Automation], grid: &Beats) {
        let Some(slot) = self.sh.strips.get(i) else { return };
        let has = slot.lock().unwrap().as_ref().is_some_and(|s| s.has_effects());
        let settings = Settings::update(mix, heard, curves, grid, has);
        let mut slot = slot.lock().unwrap();
        let old = match &mut *slot {
            Some(strip) => Some(strip.set(settings)),
            none => { *none = Some(Strip::new(settings)); None }
        };
        drop(slot);
        drop(old); // freed after the lock
    }
    /// Play interleaved stereo 48 kHz once, over whatever plays.
    pub fn preview(&self, sound: Vec<i16>) { *self.sh.preview.lock().unwrap() = Some((sound, 0)); }
    /// Repeat [from, to] seconds, or not.
    pub fn set_loop(&self, range: Option<(f64, f64)>) {
        let frames = |s: f64| (s * SRC_RATE).round() as u64;
        // Off while the two change: the callback must not see one new and one old end.
        self.sh.loop_to.store(0, SeqCst);
        if let Some((from, to)) = range {
            self.sh.loop_from.store(frames(from), SeqCst);
            self.sh.loop_to.store(frames(to), SeqCst);
        }
    }
    pub fn seek_secs(&self, s: f64) {
        let max = self.sh.len.load(Relaxed) as f64;
        self.sh.pos.store((s * SRC_RATE).clamp(0.0, max).to_bits(), Relaxed);
    }
    pub fn play(&self) {
        if self.sh.pos_frames() >= self.sh.len.load(Relaxed) as f64 { self.seek_secs(0.0); }
        self.sh.playing.store(true, Relaxed);
    }
    pub fn pause(&self) { self.sh.playing.store(false, Relaxed); }
    pub fn stop(&self) { self.pause(); self.seek_secs(0.0); }
}

fn build(sh: Arc<Shared>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let dev = host.default_output_device().ok_or("no default audio output device")?;
    let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
    let rate = cfg.sample_rate() as f64;
    let channels = cfg.channels() as usize;
    let sc: cpal::StreamConfig = cfg.config();
    let err = |e| eprintln!("[audio] stream error: {e}");
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_output_stream(sc, cb::<f32>(sh, rate, channels), err, None),
        cpal::SampleFormat::I16 => dev.build_output_stream(sc, cb::<i16>(sh, rate, channels), err, None),
        cpal::SampleFormat::U16 => dev.build_output_stream(sc, cb::<u16>(sh, rate, channels), err, None),
        f => return Err(format!("unsupported sample format {f:?}")),
    }.map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    eprintln!("[audio] stream open: {} Hz, {} ch", rate, channels);
    Ok(stream)
}

/// One track at a fractional frame, -1..1.
fn sample(tr: &[i16], pos: f64) -> [f32; 2] {
    let i = pos as usize;
    if i + 1 >= tr.len() / 2 { return [0.0; 2]; }
    let f = (pos - i as f64) as f32;
    std::array::from_fn(|c| (tr[2 * i + c] as f32 * (1.0 - f) + tr[2 * i + 2 + c] as f32 * f) / 32768.0)
}

/// Add the preview sound, if there is one, to what is already in `out`.
fn add_preview<T: SizedSample + FromSample<f32>>(sh: &Shared, out: &mut [T], channels: usize, step: f64) where f32: FromSample<T> {
    let Ok(mut preview) = sh.preview.try_lock() else { return };
    let Some((sound, at)) = &mut *preview else { return };
    for (i, frame) in out.chunks_mut(channels.max(1)).enumerate() {
        let k = *at + (i as f64 * step) as usize;
        let Some(lr) = sound.get(2 * k..2 * k + 2) else { break };
        for (c, s) in frame.iter_mut().enumerate().take(2) {
            *s = T::from_sample((f32::from_sample(*s) + lr[c] as f32 / 32768.0).clamp(-1.0, 1.0));
        }
    }
    *at += ((out.len() / channels.max(1)) as f64 * step) as usize;
    if *at * 2 >= sound.len() { *preview = None; }
}

fn cb<T: SizedSample + FromSample<f32>>(sh: Arc<Shared>, rate: f64, channels: usize)
    -> impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send + 'static where f32: FromSample<T> {
    let step = SRC_RATE / rate;
    move |out: &mut [T], _| {
        let silent = T::from_sample(0.0f32);
        let guard = sh.tracks.try_lock().ok();
        let playing = sh.playing.load(Relaxed);
        let (Some(tracks), true) = (guard, playing) else { out.fill(silent); add_preview(&sh, out, channels, step); return; };
        let len = sh.len.load(Relaxed) as f64;
        let mut strips: [_; MAX_TRACKS + 1] = std::array::from_fn(|i| sh.strips[i].try_lock().ok());
        let (loop_to, loop_from) = (sh.loop_to.load(SeqCst) as f64, sh.loop_from.load(SeqCst) as f64);
        let looping = loop_to > loop_from;
        let fade = studio_core::LOOP_FADE_SECS * SRC_RATE;
        let from = sh.pos.load(Relaxed);
        let (mut pos, mut ended) = (f64::from_bits(from), false);
        for frame in out.chunks_mut(channels.max(1)) {
            let (mut l, mut r) = (0.0f32, 0.0f32);
            if pos < len - 1.0 {
                // The end of the loop blends into what precedes its start: no click.
                let left = loop_to - pos;
                let seam = (looping && left > 0.0 && left <= fade && loop_from >= fade).then(|| ((1.0 - left / fade) as f32, loop_from - left));
                for (tr, strip) in tracks.iter().zip(&mut strips) {
                    let strip = strip.as_deref_mut().and_then(|s| s.as_mut());
                    if strip.as_ref().is_some_and(|s| s.is_silent()) { continue; }
                    let mut x = sample(tr, pos);
                    if let Some((t, before)) = seam {
                        let b = sample(tr, before);
                        x = [x[0] * (1.0 - t) + b[0] * t, x[1] * (1.0 - t) + b[1] * t];
                    }
                    // After the seam: echoes and rooms ring across it.
                    if let Some(strip) = strip { x = strip.run(x, pos); }
                    l += x[0];
                    r += x[1];
                }
                if let Some(master) = strips[MASTER_STRIP].as_deref_mut().and_then(|s| s.as_mut()) { [l, r] = master.run([l, r], pos); }
                let inside = pos < loop_to;
                pos += step;
                // Only when playback runs into the end: after a seek past it, the song goes on.
                if looping && inside && pos >= loop_to { pos += loop_from - loop_to; }
            } else {
                ended = true;
                pos = len;
            }
            let (l, r) = (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0));
            for (c, s) in frame.iter_mut().enumerate() {
                *s = T::from_sample(match (channels, c) { (1, _) => (l + r) * 0.5, (_, 0) => l, (_, 1) => r, _ => 0.0 });
            }
        }
        sh.advance(from, pos, ended);
        add_preview(&sh, out, channels, step);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(len: u64) -> Arc<Shared> {
        Arc::new(Shared {
            pos: AtomicU64::new(0f64.to_bits()),
            playing: AtomicBool::new(true),
            len: AtomicU64::new(len),
            tracks: Mutex::new(vec![Arc::new(vec![16384i16; 2 * len as usize])]),
            preview: Mutex::new(None),
            strips: std::array::from_fn(|_| Mutex::new(None)),
            loop_from: AtomicU64::new(0),
            loop_to: AtomicU64::new(0),
        })
    }

    #[test]
    fn a_seek_during_the_callback_wins() {
        let a = Audio { sh: shared(480_000) };
        let from = a.sh.pos.load(Relaxed);
        a.seek_secs(5.0); // the user clicks while the callback is mixing
        a.sh.advance(from, 512.0, false);
        assert_eq!(a.sh.pos_secs(), 5.0);
        // Also when that callback had just reached the end: it must not stop playback.
        let from = a.sh.pos.load(Relaxed);
        a.seek_secs(0.0);
        a.sh.advance(from, 480_000.0, true);
        assert_eq!(a.sh.pos_secs(), 0.0);
        assert!(a.sh.playing.load(Relaxed));
    }

    #[test]
    fn a_preview_plays_once_without_playback() {
        let sh = shared(100);
        sh.playing.store(false, Relaxed);
        Audio { sh: sh.clone() }.preview(vec![8192; 2 * 100]);
        let mut call = cb::<f32>(sh.clone(), SRC_RATE, 2);
        let t = cpal::StreamInstant::ZERO;
        let info = cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp { callback: t, playback: t });
        let mut out = vec![0f32; 2 * 80];
        call(&mut out, &info);
        assert!(out.iter().all(|s| (s - 0.25).abs() < 1e-4));
        call(&mut out, &info);
        assert!(out[2 * 19] > 0.2 && out[2 * 21] == 0.0);
        call(&mut out, &info);
        assert!(out.iter().all(|s| *s == 0.0) && sh.pos_frames() == 0.0);
    }

    #[test]
    fn plays_exactly_what_is_exported() {
        let sh = shared(48_000);
        let track: Vec<i16> = (0..96_000).map(|i| (((i / 2) as f32 * 0.05).sin() * 9000.0) as i16).collect();
        *sh.tracks.lock().unwrap() = vec![Arc::new(track.clone())];
        let a = Audio { sh: sh.clone() };
        let grid = Beats { bpm: 120.0, first: 0.0, per_bar: 4 };
        let mix = TrackMix { volume: 0.8, pan: -0.3, fx: studio_core::Fx::preset("dreamy voice").unwrap(), ..Default::default() };
        let curves = [Automation { track: "t".into(), param: "high_cut".into(), points: vec![(0.0, 300.0), (0.6, 9000.0)] }];
        let master = TrackMix { fx: studio_core::Fx::preset("finished").unwrap(), ..Default::default() };
        a.set_strip(0, &mix, true, &curves, &grid);
        a.set_strip(MASTER_STRIP, &master, true, &[], &grid);
        let mut call = cb::<f32>(sh.clone(), SRC_RATE, 2);
        let t = cpal::StreamInstant::ZERO;
        let info = cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp { callback: t, playback: t });
        let mut heard = vec![];
        for _ in 0..40 {
            let mut out = vec![0f32; 2 * 512];
            call(&mut out, &info);
            heard.extend(out);
        }
        let mut exported: Vec<[f32; 2]> = track.chunks(2).map(|f| [f[0] as f32 / 32768.0, f[1] as f32 / 32768.0]).collect();
        studio_synth::strip::apply(&mut exported, Settings::new(&mix, true, &curves, &grid));
        studio_synth::strip::apply(&mut exported, Settings::new(&master, true, &[], &grid));
        assert!(heard.iter().zip(exported.iter().flatten()).all(|(a, b)| (a - b.clamp(-1.0, 1.0)).abs() < 1e-6));
    }

    #[test]
    fn loops_without_a_click() {
        // A ramp from 0 to 0.5: a plain jump back would be a big step.
        let sh = shared(48_000);
        *sh.tracks.lock().unwrap() = vec![Arc::new((0..48_000).flat_map(|i| [(i / 3) as i16; 2]).collect())];
        let a = Audio { sh: sh.clone() };
        a.set_loop(Some((0.25, 0.5)));
        a.seek_secs(0.4);
        let mut call = cb::<f32>(sh.clone(), SRC_RATE, 2);
        let t = cpal::StreamInstant::ZERO;
        let info = cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp { callback: t, playback: t });
        let mut out = vec![0f32; 2 * 12_000];
        call(&mut out, &info);
        assert_eq!(a.sh.pos_frames(), 19_200.0, "a quarter of a second on: exactly one round");
        let biggest = out.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(biggest < 0.001, "step of {biggest}");
        // Past the loop, playback goes on.
        a.seek_secs(0.6);
        call(&mut out, &info);
        assert_eq!(a.sh.pos_frames(), 28_800.0 + 12_000.0);
    }

    #[test]
    fn callback_mixes_advances_and_stops_at_the_end() {
        let sh = shared(100);
        let mut call = cb::<f32>(sh.clone(), SRC_RATE, 2);
        let t = cpal::StreamInstant::ZERO;
        let info = cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp { callback: t, playback: t });
        let mut out = vec![0f32; 2 * 64];
        call(&mut out, &info);
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-4));
        assert_eq!(sh.pos_frames(), 64.0);
        call(&mut out, &info);
        assert_eq!(sh.pos_frames(), 100.0);
        assert!(!sh.playing.load(Relaxed));
    }
}
