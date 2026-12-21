//! Own mixer on cpal. The stream lives on a dedicated thread (cpal streams are not `Send` everywhere).
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

pub const MAX_TRACKS: usize = 16;
const SRC_RATE: f64 = 48_000.0;

pub struct Shared {
    /// Position in source frames (f64 bits).
    pos: AtomicU64,
    pub playing: AtomicBool,
    /// Length in source frames.
    pub len: AtomicU64,
    gains: [AtomicU32; MAX_TRACKS],
    tracks: Mutex<Vec<Arc<Vec<f32>>>>,
}

impl Shared {
    pub fn pos_frames(&self) -> f64 { f64::from_bits(self.pos.load(Relaxed)) }
    pub fn pos_secs(&self) -> f64 { self.pos_frames() / SRC_RATE }
    pub fn len_secs(&self) -> f64 { self.len.load(Relaxed) as f64 / SRC_RATE }
}

#[derive(Clone)]
pub struct Audio { pub sh: Arc<Shared> }

impl Audio {
    /// Opens the default output device. Err(message) if there is none.
    pub fn start() -> Result<Audio, String> {
        let sh = Arc::new(Shared {
            pos: AtomicU64::new(0f64.to_bits()),
            playing: AtomicBool::new(false),
            len: AtomicU64::new(0),
            gains: std::array::from_fn(|_| AtomicU32::new(1f32.to_bits())),
            tracks: Mutex::new(Vec::new()),
        });
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let sh2 = sh.clone();
        std::thread::Builder::new().name("audio".into()).spawn(move || match build(sh2) {
            Ok(stream) => { let _ = tx.send(Ok(())); let _keep = stream; loop { std::thread::park(); } }
            Err(e) => { let _ = tx.send(Err(e)); }
        }).map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())??;
        Ok(Audio { sh })
    }

    /// Replace the mixed tracks (interleaved stereo f32 @ 48 kHz). Keeps the position clamped.
    /// With `keep_pos` the position survives (switching between the mix and the stems).
    pub fn set_tracks(&self, tracks: Vec<Arc<Vec<f32>>>, keep_pos: bool) {
        let len = tracks.iter().map(|t| t.len() / 2).max().unwrap_or(0) as u64;
        *self.sh.tracks.lock().unwrap() = tracks.into_iter().take(MAX_TRACKS).collect();
        self.sh.len.store(len, Relaxed);
        if keep_pos { self.seek_secs(self.sh.pos_secs()); } else { self.seek_secs(0.0); }
    }
    pub fn set_gain(&self, i: usize, g: f32) { if i < MAX_TRACKS { self.sh.gains[i].store(g.to_bits(), Relaxed); } }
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

fn cb<T: SizedSample + FromSample<f32>>(sh: Arc<Shared>, rate: f64, channels: usize)
    -> impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send + 'static {
    let step = SRC_RATE / rate;
    move |out: &mut [T], _| {
        let silent = T::from_sample(0.0f32);
        let guard = sh.tracks.try_lock().ok();
        let playing = sh.playing.load(Relaxed);
        let (Some(tracks), true) = (guard, playing) else { out.fill(silent); return; };
        let gains: [f32; MAX_TRACKS] = std::array::from_fn(|i| f32::from_bits(sh.gains[i].load(Relaxed)));
        let len = sh.len.load(Relaxed) as f64;
        let mut pos = sh.pos_frames();
        for frame in out.chunks_mut(channels.max(1)) {
            let (mut l, mut r) = (0.0f32, 0.0f32);
            if pos < len - 1.0 {
                let i = pos as usize;
                let f = (pos - i as f64) as f32;
                for (t, tr) in tracks.iter().enumerate() {
                    let g = gains[t];
                    if g == 0.0 { continue; }
                    let n = tr.len() / 2;
                    if i + 1 >= n { continue; }
                    l += g * (tr[2 * i] * (1.0 - f) + tr[2 * i + 2] * f);
                    r += g * (tr[2 * i + 1] * (1.0 - f) + tr[2 * i + 3] * f);
                }
                pos += step;
            } else {
                sh.playing.store(false, Relaxed);
                pos = len;
            }
            let (l, r) = (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0));
            for (c, s) in frame.iter_mut().enumerate() {
                *s = T::from_sample(match (channels, c) { (1, _) => (l + r) * 0.5, (_, 0) => l, (_, 1) => r, _ => 0.0 });
            }
        }
        sh.pos.store(pos.to_bits(), Relaxed);
    }
}
