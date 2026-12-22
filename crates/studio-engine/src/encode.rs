//! Audio export: read one of our WAVs (48 kHz stereo 16-bit) and write it as WAV, FLAC or MP3.
//! Both encoders are compiled in (no ffmpeg needed, same on Linux and Windows):
//! FLAC = `flacenc` (pure Rust), MP3 = LAME via `mp3lame-encoder` (built from bundled source).

use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use studio_core::ExportFormat;

/// Tags written where the format supports them (MP3 for now).
pub struct Tags<'a> {
    pub title: &'a str,
    pub comment: &'a str,
}

pub fn encode(src: &Path, dst: &Path, format: ExportFormat, tags: &Tags) -> Result<()> {
    if format == ExportFormat::Wav {
        std::fs::copy(src, dst).with_context(|| format!("copy to {}", dst.display()))?;
        return Ok(());
    }
    let (samples, channels, rate) = read_i16(src)?;
    write(&samples, channels, rate, dst, format, tags)
}

/// Mix stereo WAVs of the same rate, each with its [left, right] gain, into one file.
pub fn encode_mix(sources: &[(PathBuf, [f32; 2])], dst: &Path, format: ExportFormat, tags: &Tags) -> Result<()> {
    let mut sum: Vec<f32> = Vec::new();
    let mut rate = studio_core::SAMPLE_RATE;
    for (src, gains) in sources.iter().filter(|(_, g)| *g != [0.0, 0.0]) {
        let (samples, channels, r) = read_i16(src)?;
        if channels != 2 {
            bail!("{} is not stereo", src.display());
        }
        rate = r;
        sum.resize(sum.len().max(samples.len()), 0.0);
        for (i, s) in samples.iter().enumerate() {
            sum[i] += *s as f32 * gains[i % 2];
        }
    }
    if sum.is_empty() {
        bail!("nothing to hear in the mix: every track is muted or at zero volume");
    }
    let samples: Vec<i16> = sum.into_iter().map(|s| s.round() as i16).collect(); // `as` clips, like the player
    write(&samples, 2, rate, dst, format, tags)
}

fn write(samples: &[i16], channels: u16, rate: u32, dst: &Path, format: ExportFormat, tags: &Tags) -> Result<()> {
    let bytes = match format {
        ExportFormat::Flac => flac(samples, channels, rate)?,
        ExportFormat::Mp3 => mp3(samples, channels, rate, tags)?,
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
