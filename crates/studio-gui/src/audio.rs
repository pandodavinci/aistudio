//! Own mixer on cpal. The stream lives on a dedicated thread (cpal streams are not `Send` everywhere).
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Mutex};
use studio_core::{Automation, Beats, TrackMix};
use studio_synth::strip::{Settings, Strip};

pub const MAX_TRACKS: usize = 32;
/// The strip of the whole mix.
pub const MASTER_STRIP: usize = MAX_TRACKS;
const SRC_RATE: f64 = 48_000.0;

/// New settings for a strip, on their way from the UI to the callback, which owns the strips. Held by
/// either for an instant only.
#[derive(Default)]
struct Mail {
    settings: Option<Settings>,
    /// Another song: begin with a new strip.
    reset: bool,
    /// What the callback has replaced, for the UI to free.
    old: (Option<Settings>, Option<Strip>),
    /// The strip has its effects already.
    effects: bool,
}

impl Mail {
    /// In the callback: moves things, allocates and frees nothing. `old` is empty when there is something
    /// new, the UI has seen to that.
    fn deliver(&mut self, strip: &mut Option<Strip>) {
        if std::mem::take(&mut self.reset) { self.old.1 = strip.take(); }
        if let Some(new) = self.settings.take() {
            match strip {
                Some(s) => self.old.0 = Some(s.set(new)),
                None => *strip = Some(Strip::new(new)),
            }
        }
        self.effects = strip.as_ref().is_some_and(|s| s.has_effects());
    }
}

pub struct Shared {
    /// Position in source frames (f64 bits).
    pos: AtomicU64,
    pub playing: AtomicBool,
    /// Length in source frames.
    pub len: AtomicU64,
    tracks: Mutex<Vec<Arc<Vec<i16>>>>,
    /// Fader, effects and curves per track, and last of the whole mix. None yet: played as it is.
    mail: [Mutex<Mail>; MAX_TRACKS + 1],
    /// A single sound over everything, playing or not: samples (48 kHz) and the next frame.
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
            mail: std::array::from_fn(|_| Default::default()),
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
    /// `set_strips` sets the faders of the new tracks: they are never heard without.
    pub fn set_tracks(&self, tracks: Vec<Arc<Vec<i16>>>, keep_pos: bool, set_strips: impl FnOnce()) {
        let len = tracks.iter().map(|t| t.len() / 2).max().unwrap_or(0) as u64;
        // Held until the length and position match the new tracks: the callback is silent meanwhile.
        let mut current = self.sh.tracks.lock().unwrap();
        *current = tracks.into_iter().take(MAX_TRACKS).collect();
        if !keep_pos {
            // Another song: nothing of the last one rings on.
            for m in &self.sh.mail {
                let mut m = m.lock().unwrap();
                let gone = (m.settings.take(), std::mem::take(&mut m.old));
                m.reset = true;
                drop(m);
                drop(gone);
            }
        }
        self.sh.len.store(len, Relaxed);
        if keep_pos { self.seek_secs(self.sh.pos_secs()); } else { self.seek_secs(0.0); }
        set_strips();
    }
    /// Fader, effects and curves of a track, or of the whole mix (`MASTER_STRIP`). What is still
    /// sounding (echoes, room) goes on when they change.
    pub fn set_strip(&self, i: usize, mix: &TrackMix, heard: bool, curves: &[Automation], grid: &Beats) {
        let Some(mail) = self.sh.mail.get(i) else { return };
        // Settings the callback has not seen are taken back first: until there are new ones, whether the
        // strip has effects can't change.
        let (has, gone) = {
            let mut m = mail.lock().unwrap();
            (m.effects && !m.reset, (m.settings.take(), std::mem::take(&mut m.old)))
        };
        drop(gone);
        let settings = Settings::update(mix, heard, curves, grid, has);
        mail.lock().unwrap().settings = Some(settings);
    }
    /// Play interleaved stereo 48 kHz once, over whatever plays.
    pub fn preview(&self, sound: Vec<i16>) {
        let old = self.sh.preview.lock().unwrap().replace((sound, 0));
        drop(old); // freed after the lock
    }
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
    let f = (pos - i as f64) as f32;
    let at = |i: usize| tr.get(2 * i..2 * i + 2).map_or([0.0; 2], |s| [s[0] as f32, s[1] as f32]);
    let (a, b) = (at(i), at(i + 1));
    std::array::from_fn(|c| (a[c] * (1.0 - f) + b[c] * f) / 32768.0)
}

/// From 48 kHz to the rate of the device. Everything before it runs at 48 kHz, so that it sounds the
/// same on every device, and like the export.
struct Resampler {
    /// Our frames per frame of the device.
    step: f64,
    /// Where between `a` and `b`; from 1 on, they have to move on first.
    at: f64,
    a: [f32; 2],
    b: [f32; 2],
}

impl Resampler {
    fn new(rate: f64) -> Self { Self { step: SRC_RATE / rate, at: 2.0, a: [0.0; 2], b: [0.0; 2] } }
    fn next(&mut self, mut source: impl FnMut() -> [f32; 2]) -> [f32; 2] {
        if self.step == 1.0 { return source(); }
        while self.at >= 1.0 {
            self.a = std::mem::replace(&mut self.b, source());
            self.at -= 1.0;
        }
        let t = self.at as f32;
        self.at += self.step;
        std::array::from_fn(|c| self.a[c] * (1.0 - t) + self.b[c] * t)
    }
}

/// The song during one callback.
struct Song<'a> {
    tracks: &'a [Arc<Vec<i16>>],
    strips: &'a mut [Option<Strip>],
    pos: f64,
    len: f64,
    /// Repeat between these; an end of 0 = off.
    loop_from: f64,
    loop_to: f64,
    ended: bool,
}

impl Song<'_> {
    /// The next frame, at 48 kHz.
    fn next(&mut self) -> [f32; 2] {
        if self.pos >= self.len {
            (self.ended, self.pos) = (true, self.len);
            return [0.0; 2];
        }
        let (pos, loop_from, loop_to) = (self.pos, self.loop_from, self.loop_to);
        let looping = loop_to > loop_from;
        // The end of the loop blends into what precedes its start: no click.
        let fade = studio_core::LOOP_FADE_SECS * SRC_RATE;
        let left = loop_to - pos;
        let seam = (looping && left > 0.0 && left <= fade && loop_from >= fade).then(|| ((1.0 - left / fade) as f32, loop_from - left));
        let mut sum = [0.0f32; 2];
        let (strips, master) = self.strips.split_at_mut(MASTER_STRIP);
        for (tr, strip) in self.tracks.iter().zip(strips) {
            if strip.as_ref().is_some_and(|s| s.is_silent()) { continue; }
            let mut x = sample(tr, pos);
            if let Some((t, before)) = seam {
                let b = sample(tr, before);
                x = [x[0] * (1.0 - t) + b[0] * t, x[1] * (1.0 - t) + b[1] * t];
            }
            // After the seam: echoes and rooms ring across it.
            if let Some(strip) = strip { x = strip.run(x, pos); }
            sum = [sum[0] + x[0], sum[1] + x[1]];
        }
        if let Some(master) = &mut master[0] { sum = master.run(sum, pos); }
        self.pos += 1.0;
        // Only when playback runs into the end: after a seek past it, the song goes on.
        if looping && pos < loop_to && self.pos >= loop_to { self.pos += loop_from - loop_to; }
        sum.map(|x| x.clamp(-1.0, 1.0))
    }
}

/// The audio callback. It never waits, allocates or frees: what it can't lock is left for the next buffer,
/// and what it no longer needs stays where the UI finds it.
fn cb<T: SizedSample + FromSample<f32>>(sh: Arc<Shared>, rate: f64, channels: usize)
    -> impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send + 'static {
    let mut strips: [Option<Strip>; MAX_TRACKS + 1] = std::array::from_fn(|_| None);
    let mut resampler = Resampler::new(rate);
    move |out: &mut [T], _| {
        // Before the mail: new tracks come with theirs (`set_tracks`).
        let tracks = sh.tracks.try_lock().ok();
        for (strip, mail) in strips.iter_mut().zip(&sh.mail) {
            // The UI is writing just now: the settings from before go on for a buffer.
            if let Ok(mut m) = mail.try_lock() { m.deliver(strip); }
        }
        let mut preview = sh.preview.try_lock().ok();
        let from = sh.pos.load(Relaxed);
        let len = sh.len.load(Relaxed) as f64;
        let mut song = tracks.as_ref().filter(|_| sh.playing.load(Relaxed)).map(|tracks| Song {
            tracks, strips: &mut strips, pos: f64::from_bits(from), len, ended: false,
            // A loop up to the end of the song may be meant to end a moment after it.
            loop_to: (sh.loop_to.load(SeqCst) as f64).min(len), loop_from: sh.loop_from.load(SeqCst) as f64,
        });
        let mut next = || {
            let x = song.as_mut().map_or([0.0; 2], |s| s.next());
            let Some((sound, at)) = preview.as_mut().and_then(|p| p.as_mut()) else { return x };
            // Played to its end it stays there: the UI frees it with the next one.
            let Some(p) = sound.get(2 * *at..2 * *at + 2) else { return x };
            *at += 1;
            std::array::from_fn(|c| (x[c] + p[c] as f32 / 32768.0).clamp(-1.0, 1.0))
        };
        for frame in out.chunks_mut(channels.max(1)) {
            let [l, r] = resampler.next(&mut next);
            for (c, s) in frame.iter_mut().enumerate() {
                *s = T::from_sample(match (channels, c) { (1, _) => (l + r) * 0.5, (_, 0) => l, (_, 1) => r, _ => 0.0 });
            }
        }
        if let Some(s) = song { sh.advance(from, s.pos, s.ended); }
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
            mail: std::array::from_fn(|_| Default::default()),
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

    /// Plays `frames` frames of a device at `rate`, stereo.
    fn play(sh: &Arc<Shared>, rate: f64, frames: usize) -> Vec<[f32; 2]> {
        let mut call = cb::<f32>(sh.clone(), rate, 2);
        let t = cpal::StreamInstant::ZERO;
        let info = cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp { callback: t, playback: t });
        let mut out = vec![0f32; 2 * frames];
        out.chunks_mut(2 * 441).for_each(|o| call(o, &info));
        out.chunks(2).map(|f| [f[0], f[1]]).collect()
    }
    const GRID: Beats = Beats { bpm: 120.0, first: 0.0, per_bar: 4 };

    #[test]
    fn a_muted_track_stays_silent_while_the_ui_is_busy() {
        let a = Audio { sh: shared(48_000) };
        a.set_strip(0, &TrackMix { mute: true, ..Default::default() }, false, &[], &GRID);
        let mut call = cb::<f32>(a.sh.clone(), SRC_RATE, 2);
        let t = cpal::StreamInstant::ZERO;
        let info = cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp { callback: t, playback: t });
        let mut out = vec![0f32; 2 * 512];
        call(&mut out, &info);
        // The UI holds every lock it takes for faders, as in the middle of a drag.
        let _held: Vec<_> = a.sh.mail.iter().map(|m| m.lock().unwrap()).collect();
        call(&mut out, &info);
        assert!(out.iter().all(|s| *s == 0.0) && a.sh.pos_frames() == 1024.0);
    }

    #[test]
    fn effects_come_and_go_however_the_ui_and_the_callback_meet() {
        let a = Audio { sh: shared(48_000) };
        let mut strip = None;
        let wet = TrackMix { fx: studio_core::Fx::preset("dreamy voice").unwrap(), ..Default::default() };
        let dry = TrackMix::default();
        let set = |m: &TrackMix| a.set_strip(0, m, true, &[], &GRID);
        // Settings that replace others the callback never saw must still bring what they need.
        for (steps, effects) in [(&[&wet][..], true), (&[&dry, &wet], true), (&[&wet, &dry], false), (&[&wet, &wet, &wet], true)] {
            steps.iter().for_each(|m| set(m));
            a.sh.mail[0].lock().unwrap().deliver(&mut strip);
            assert_eq!(strip.as_ref().unwrap().has_effects(), effects);
        }
        // Another song, and its settings before the callback has noticed.
        a.set_tracks(vec![], false, || ());
        set(&wet);
        a.sh.mail[0].lock().unwrap().deliver(&mut strip);
        assert!(strip.unwrap().has_effects() && a.sh.mail[0].lock().unwrap().old.1.is_some(), "the old strip waits to be freed");
    }

    #[test]
    fn sounds_the_same_at_every_device_rate() {
        // A click with an echo a beat later, and a tone behind a filter that closes.
        let mix = |f: fn(&mut studio_core::Fx)| { let mut m = TrackMix::default(); f(&mut m.fx); m };
        let mut click = vec![0i16; 2 * 96_000];
        click[2 * 100..2 * 148].fill(20_000);
        let tone = (0..96_000).flat_map(|i| [((i as f32 * 3000.0 / 48_000.0 * std::f32::consts::TAU).sin() * 16_000.0) as i16; 2]).collect();
        let level = |x: &[[f32; 2]]| x.iter().fold(0.0f32, |m, f| m.max(f[0].abs()));
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let sh = shared(96_000);
            *sh.tracks.lock().unwrap() = vec![Arc::new(click.clone())];
            let a = Audio { sh: sh.clone() };
            a.set_strip(0, &mix(|f| (f.echo, f.echo_beats) = (1.0, 1.0)), true, &[], &GRID);
            let out = play(&sh, rate, rate as usize);
            assert!((sh.pos_frames() - 48_000.0).abs() <= 2.0, "a second is a second at {rate}: {}", sh.pos_frames());
            let echo = (rate as usize / 10..out.len()).max_by(|a, b| out[*a][0].abs().total_cmp(&out[*b][0].abs())).unwrap() as f64 / rate;
            assert!((echo - 0.5026).abs() < 0.0015, "{rate}: echo at {echo}");

            let sh = shared(96_000);
            *sh.tracks.lock().unwrap() = vec![Arc::new(Vec::clone(&tone))];
            Audio { sh: sh.clone() }.set_strip(0, &mix(|f| f.high_cut = 3000.0), true, &[], &GRID);
            let heard = level(&play(&sh, rate, rate as usize)[rate as usize / 2..]) / (16_000.0 / 32_768.0);
            // At its corner such a filter lets 0.71 through.
            assert!((heard - 0.707).abs() < 0.02, "{rate}: {heard}");
        }
        // A preview lasts as long as it should, too.
        let sh = shared(100);
        sh.playing.store(false, Relaxed);
        Audio { sh: sh.clone() }.preview(vec![8192; 2 * 4800]);
        let sounding = play(&sh, 44_100.0, 8820).iter().filter(|f| f[0] > 0.2).count();
        assert!((sounding as i32 - 4410).abs() <= 1, "{sounding}");
    }

    #[test]
    fn a_loop_to_the_very_end_goes_on() {
        // Also when it is meant to end a little after the audio does.
        for to in [1.0, 1.01] {
            let a = Audio { sh: shared(48_000) };
            a.set_loop(Some((0.5, to)));
            a.seek_secs(0.9);
            let out = play(&a.sh, SRC_RATE, 48_000);
            assert!(a.sh.playing.load(Relaxed) && out.iter().all(|f| f[0] > 0.49));
            assert_eq!(a.sh.pos_frames(), 43_200.0, "two whole rounds");
        }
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
