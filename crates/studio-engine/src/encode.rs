//! Audio export: read one of our WAVs (48 kHz stereo 16-bit) and write it as WAV, FLAC or MP3.
//! Both encoders are compiled in (no ffmpeg needed, same on Linux and Windows):
//! FLAC = `flacenc` (pure Rust), MP3 = LAME via `mp3lame-encoder` (built from bundled source).

use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use studio_core::{Automation, Beats, ExportFormat, TrackMix};
use studio_synth::strip;

/// Tags written where the format supports them (MP3 for now).
pub struct Tags<'a> {
    pub title: &'a str,
    pub comment: &'a str,
}

/// What to write of the audio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Whole,
    /// [start, end] in seconds, as a seamless loop.
    Loop([f64; 2]),
    /// All of it, after this many seconds of silence.
    Delayed(f64),
}

impl Part {
    fn of(self, samples: Vec<i16>, channels: usize, rate: u32) -> Result<Vec<i16>> {
        match self {
            Part::Whole => Ok(samples),
            Part::Loop(range) => cut_loop(&samples, channels, rate, range),
            Part::Delayed(secs) => {
                let mut out = vec![0; (secs * rate as f64).round() as usize * channels];
                out.extend(samples);
                Ok(out)
            }
        }
    }
}

pub fn encode(src: &Path, dst: &Path, format: ExportFormat, tags: &Tags, part: Part) -> Result<()> {
    if format == ExportFormat::Wav && part == Part::Whole {
        std::fs::copy(src, dst).with_context(|| format!("copy to {}", dst.display()))?;
        return Ok(());
    }
    let (samples, channels, rate) = read_i16(src)?;
    let samples = part.of(samples, channels as usize, rate)?;
    write(&samples, channels, rate, dst, format, tags)
}

/// The samples of `range`, its end blended into what comes before its start (as the player does),
/// so that playing it over and over has no click.
fn cut_loop(samples: &[i16], channels: usize, rate: u32, range: [f64; 2]) -> Result<Vec<i16>> {
    let frames = samples.len() / channels;
    let [from, to] = range.map(|s| ((s.max(0.0) * rate as f64).round() as usize).min(frames));
    let fade = (studio_core::LOOP_FADE_SECS * rate as f64) as usize;
    if to < from + 2 * fade {
        bail!("the loop is empty or too short");
    }
    let mut out = samples[from * channels..to * channels].to_vec();
    if from >= fade {
        let tail = out.len() - fade * channels;
        for (i, s) in out[tail..].iter_mut().enumerate() {
            let t = (i / channels) as f32 / fade as f32;
            let before = samples[(from - fade) * channels + i] as f32;
            *s = (*s as f32 * (1.0 - t) + before * t).round() as i16;
        }
    }
    Ok(out)
}

/// A track of a mix: its file and everything that shapes it.
pub struct Source {
    pub path: PathBuf,
    pub mix: TrackMix,
    pub heard: bool,
    pub curves: Vec<Automation>,
}

/// Mix stereo WAVs of the same rate into one file, as the player does. `master`: of the whole mix.
/// Returns the peak level, 0..1.
pub fn encode_mix(sources: &[Source], master: Option<&Source>, grid: &Beats, dst: &Path, format: ExportFormat, tags: &Tags, part: Part) -> Result<f32> {
    let sum = mixdown(sources, master, grid)?;
    let samples: Vec<i16> = sum.iter().flatten().map(|s| (s * 32768.0).round() as i16).collect(); // `as` clips, like the player
    let samples = part.of(samples, 2, studio_core::SAMPLE_RATE)?;
    write(&samples, 2, studio_core::SAMPLE_RATE, dst, format, tags)?;
    Ok(samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f32 / 32768.0)
}

/// The sound of a mix, -1..1 and beyond.
pub fn mixdown(sources: &[Source], master: Option<&Source>, grid: &Beats) -> Result<Vec<[f32; 2]>> {
    let mut sum: Vec<[f32; 2]> = Vec::new();
    for s in sources.iter().filter(|s| s.heard && (s.mix.volume > 0.0 || s.curves.iter().any(|c| c.param == "volume"))) {
        let (samples, channels, rate) = read_i16(&s.path)?;
        if channels != 2 || rate != studio_core::SAMPLE_RATE {
            bail!("{} is not 48 kHz stereo", s.path.display());
        }
        let mut audio: Vec<[f32; 2]> = samples.chunks_exact(2).map(|f| [f[0] as f32 / 32768.0, f[1] as f32 / 32768.0]).collect();
        strip::apply(&mut audio, strip::Settings::new(&s.mix, true, &s.curves, grid));
        sum.resize(sum.len().max(audio.len()), [0.0; 2]);
        for (out, f) in sum.iter_mut().zip(&audio) {
            out[0] += f[0];
            out[1] += f[1];
        }
    }
    if sum.is_empty() {
        bail!("nothing to hear in the mix: every track is muted or at zero volume");
    }
    if let Some(m) = master {
        strip::apply(&mut sum, strip::Settings::new(&m.mix, true, &m.curves, grid));
    }
    Ok(sum)
}

fn write(samples: &[i16], channels: u16, rate: u32, dst: &Path, format: ExportFormat, tags: &Tags) -> Result<()> {
    let bytes = match format {
        ExportFormat::Flac => flac(samples, channels, rate)?,
        ExportFormat::Mp3 => mp3(samples, channels, rate, tags)?,
        ExportFormat::Ogg => ogg(samples, channels, rate, tags)?,
        ExportFormat::Wav => {
            let spec = hound::WavSpec { channels, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(dst, spec).with_context(|| format!("write {}", dst.display()))?;
            for &s in samples {
                w.write_sample(s)?;
            }
            return Ok(w.finalize()?);
        }
    };
    std::fs::write(dst, bytes).with_context(|| format!("write {}", dst.display()))
}

/// Interleaved 16-bit samples, channel count, sample rate.
fn read_i16(src: &Path) -> Result<(Vec<i16>, u16, u32)> {
    let mut r = hound::WavReader::open(src).with_context(|| format!("open {}", src.display()))?;
    let spec = r.spec();
    let samples: Vec<i16> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => r.samples::<i16>().collect::<Result<_, _>>()?,
        (hound::SampleFormat::Float, 32) => r
            .samples::<f32>()
            .map(|s| s.map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16))
            .collect::<Result<_, _>>()?,
        (f, b) => bail!("unsupported WAV sample format {f:?} {b}-bit in {}", src.display()),
    };
    Ok((samples, spec.channels, spec.sample_rate))
}

fn flac(samples: &[i16], channels: u16, rate: u32) -> Result<Vec<u8>> {
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;
    let wide: Vec<i32> = samples.iter().map(|&s| s as i32).collect();
    let config = flacenc::config::Encoder::default().into_verified().map_err(|(_, e)| anyhow!("flac config: {e:?}"))?;
    let source = flacenc::source::MemSource::from_samples(&wide, channels as usize, 16, rate as usize);
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|e| anyhow!("flac encode: {e:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream.write(&mut sink).map_err(|e| anyhow!("flac write: {e:?}"))?;
    Ok(sink.as_slice().to_vec())
}

/// Ogg Vorbis, quality 7 (about 220 kbps). Exactly as long as the input: loops stay seamless.
fn ogg(samples: &[i16], channels: u16, rate: u32, tags: &Tags) -> Result<Vec<u8>> {
    use std::num::{NonZeroU8, NonZeroU32};
    use vorbis_rs::{VorbisBitrateManagementStrategy as Rate, VorbisEncoderBuilder};
    let (rate, count) = (NonZeroU32::new(rate).context("rate")?, NonZeroU8::new(channels as u8).context("channels")?);
    let mut out = Vec::new();
    let mut builder = VorbisEncoderBuilder::new_with_serial(rate, count, &mut out, 1);
    builder.bitrate_management_strategy(Rate::QualityVbr { target_quality: 0.7 });
    builder.comment_tag("TITLE", tags.title).map_err(|e| anyhow!("ogg title: {e}"))?;
    let mut enc = builder.build().map_err(|e| anyhow!("ogg: {e}"))?;
    let mut sides = vec![Vec::with_capacity(4096); channels as usize];
    for part in samples.chunks(4096 * channels as usize) {
        for (c, side) in sides.iter_mut().enumerate() {
            side.clear();
            side.extend(part.iter().skip(c).step_by(channels as usize).map(|s| *s as f32 / 32768.0));
        }
        enc.encode_audio_block(&sides).map_err(|e| anyhow!("ogg encode: {e}"))?;
    }
    enc.finish().map_err(|e| anyhow!("ogg finish: {e}"))?;
    Ok(out)
}

fn mp3(samples: &[i16], channels: u16, rate: u32, tags: &Tags) -> Result<Vec<u8>> {
    use mp3lame_encoder::{Bitrate, Builder, FlushNoGap, Id3Tag, InterleavedPcm, Quality};
    let mut b = Builder::new().context("LAME init")?;
    b.set_num_channels(channels as u8).map_err(|e| anyhow!("lame channels: {e:?}"))?;
    b.set_sample_rate(rate).map_err(|e| anyhow!("lame rate: {e:?}"))?;
    b.set_brate(Bitrate::Kbps320).map_err(|e| anyhow!("lame bitrate: {e:?}"))?;
    b.set_quality(Quality::Best).map_err(|e| anyhow!("lame quality: {e:?}"))?;
    let title: String = tags.title.chars().take(120).collect();
    b.set_id3_tag(Id3Tag {
        title: title.as_bytes(),
        artist: b"Studio",
        album: &[],
        album_art: &[],
        year: &[],
        comment: tags.comment.as_bytes(),
    })
    .map_err(|e| anyhow!("lame tags: {e:?}"))?;
    let mut enc = b.build().map_err(|e| anyhow!("lame build: {e:?}"))?;
    let mut out = Vec::with_capacity(samples.len() / 4);
    // Chunks of whole frames, so the output buffer stays small.
    let chunk = 1152 * 32 * channels as usize;
    for part in samples.chunks(chunk) {
        out.reserve(mp3lame_encoder::max_required_buffer_size(part.len() / channels as usize));
        enc.encode_to_vec(InterleavedPcm(part), &mut out).map_err(|e| anyhow!("lame encode: {e:?}"))?;
    }
    out.reserve(7200);
    enc.flush_to_vec::<FlushNoGap>(&mut out).map_err(|e| anyhow!("lame flush: {e:?}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loops_have_no_step_at_the_seam() {
        // A ramp: cut anywhere, a loop of it would jump from its last value to its first.
        let ramp: Vec<i16> = (0..48_000).flat_map(|i| [(i / 2) as i16, -((i / 2) as i16)]).collect();
        let out = cut_loop(&ramp, 2, 48_000, [0.25, 0.75]).unwrap();
        assert_eq!(out.len(), 48_000);
        assert_eq!(out[..100], ramp[24_000..24_100]);
        let (last, first) = (out[out.len() - 2], out[0]);
        assert!((last - first).abs() < 50, "{last} then {first}");
        assert!(cut_loop(&ramp, 2, 48_000, [0.5, 0.5]).is_err());
        // From the very start there is nothing to blend with.
        assert_eq!(cut_loop(&ramp, 2, 48_000, [0.0, 0.5]).unwrap(), ramp[..48_000]);
    }
}
