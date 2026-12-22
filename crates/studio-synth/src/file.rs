//! Song audio on disk: 16-bit, 48 kHz, stereo. FLAC, which takes about a third of the space of a WAV
//! and gives back exactly the same samples; WAV is read too (workers write it, old songs have it).

use std::path::{Path, PathBuf};
use studio_core::SAMPLE_RATE;

fn is_flac(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("flac"))
}

/// Interleaved samples, channels, sample rate.
pub fn read(path: &Path) -> Result<(Vec<i16>, u16, u32), String> {
    let fail = |e: &dyn std::fmt::Display| format!("read {}: {e}", path.display());
    if is_flac(path) {
        let mut r = claxon::FlacReader::open(path).map_err(|e| fail(&e))?;
        let info = r.streaminfo();
        if info.bits_per_sample != 16 {
            return Err(fail(&"not 16-bit"));
        }
        let mut out = Vec::with_capacity(info.samples.unwrap_or(0) as usize * info.channels as usize);
        let mut blocks = r.blocks();
        let mut buf = Vec::new();
        while let Some(block) = blocks.read_next_or_eof(buf).map_err(|e| fail(&e))? {
            let channels: Vec<&[i32]> = (0..block.channels()).map(|c| block.channel(c)).collect();
            for i in 0..block.duration() as usize {
                out.extend(channels.iter().map(|c| c[i] as i16));
            }
            buf = block.into_buffer();
        }
        return Ok((out, info.channels as u16, info.sample_rate));
    }
    let mut r = hound::WavReader::open(path).map_err(|e| fail(&e))?;
    let spec = r.spec();
    // Sized first: a split song is seven of these in memory.
    let mut out = Vec::with_capacity(r.len() as usize);
    match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => {
            for s in r.samples::<i16>() {
                out.push(s.map_err(|e| fail(&e))?);
            }
        }
        (hound::SampleFormat::Float, 32) => {
            for s in r.samples::<f32>() {
                out.push((s.map_err(|e| fail(&e))?.clamp(-1.0, 1.0) * 32767.0) as i16);
            }
        }
        (f, b) => return Err(fail(&format!("unsupported WAV format {f:?} {b}-bit"))),
    }
    Ok((out, spec.channels, spec.sample_rate))
}

/// The same, sure to be stereo at 48 kHz.
pub fn read_stereo(path: &Path) -> Result<Vec<i16>, String> {
    match read(path)? {
        (samples, 2, SAMPLE_RATE) => Ok(samples),
        (_, channels, rate) => Err(format!("{} is not 48 kHz stereo ({rate} Hz, {channels} channels)", path.display())),
    }
}

pub fn flac(samples: &[i16], channels: u16, rate: u32) -> Result<Vec<u8>, String> {
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;
    let wide: Vec<i32> = samples.iter().map(|&s| s as i32).collect();
    let config = flacenc::config::Encoder::default().into_verified().map_err(|(_, e)| format!("flac config: {e:?}"))?;
    let source = flacenc::source::MemSource::from_samples(&wide, channels as usize, 16, rate as usize);
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size).map_err(|e| format!("flac encode: {e:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream.write(&mut sink).map_err(|e| format!("flac write: {e:?}"))?;
    let mut out = sink.as_slice().to_vec();
    // "fLaC", a 4-byte block header, then the smallest and largest block size. The encoder counts the last
    // block, which the format says not to; readers refuse a file that claims blocks under 16 samples.
    for at in [8, 10] {
        let size = u16::from_be_bytes([out[at], out[at + 1]]);
        if size < 16 {
            let largest = u16::from_be_bytes([out[10], out[11]]).max(16);
            out[at..at + 2].copy_from_slice(&largest.to_be_bytes());
        }
    }
    Ok(out)
}

/// Write 48 kHz stereo, as FLAC or WAV by the name. The file appears complete or not at all.
pub fn write(path: &Path, samples: &[i16]) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("write {}: {e}", path.display());
    // After the whole name: `vocals.wav` and `vocals.flac` can be written at the same time.
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let written = (|| {
        if is_flac(path) {
            std::fs::write(&part, flac(samples, 2, SAMPLE_RATE)?).map_err(|e| fail(&e))?;
        } else {
            let spec = hound::WavSpec { channels: 2, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(&part, spec).map_err(|e| fail(&e))?;
            let mut block = w.get_i16_writer(samples.len() as u32);
            samples.iter().for_each(|s| block.write_sample(*s));
            block.flush().map_err(|e| fail(&e))?;
            w.finalize().map_err(|e| fail(&e))?;
        }
        std::fs::rename(&part, path).map_err(|e| fail(&e))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

/// Make a FLAC next to a WAV and check that it gives back the same samples. The WAV is left alone.
pub fn compress(wav: &Path) -> Result<PathBuf, String> {
    let samples = read_stereo(wav)?;
    let to = wav.with_extension("flac");
    write(&to, &samples)?;
    if read_stereo(&to)? != samples {
        let _ = std::fs::remove_file(&to);
        return Err(format!("{} did not come out the same", to.display()));
    }
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flac_gives_back_the_same_samples() {
        let dir = std::env::temp_dir().join(format!("studio-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A tone, noise at full level, silence; and a length that is no whole number of blocks.
        let mut noise = crate::Noise(7);
        let music: Vec<i16> = (0..2 * 50_001).map(|i| match i / 30_000 { 0 => ((i as f32 * 0.03).sin() * 20_000.0) as i16, 1 => (noise.next() * 32_767.0) as i16, 2 => 0, _ => i16::MIN }).collect();
        // Last blocks of every awkward size, alone and after a whole one.
        let short = [1, 2, 15, 16, 17, 31, 33, 63].into_iter().flat_map(|n| [n, 4096 + n, 2 * 4096 + n]);
        let cuts: Vec<&[i16]> = short.map(|frames| &music[..2 * frames]).collect();
        for samples in cuts.into_iter().chain([&music[..], &music[..2 * 4096], &[]]) {
            let wav = dir.join("a.wav");
            write(&wav, samples).unwrap();
            assert_eq!(read_stereo(&wav).unwrap(), samples);
            if !samples.is_empty() {
                let flac = compress(&wav).unwrap();
                assert_eq!(read_stereo(&flac).unwrap(), samples, "{} samples", samples.len());
                std::fs::remove_file(flac).unwrap();
            }
        }
        // Where it can't be put, nothing half-made stays behind.
        std::fs::create_dir_all(dir.join("taken.wav/x")).unwrap();
        assert!(write(&dir.join("taken.wav"), &music).is_err() && !dir.join("taken.wav.part").exists());
        assert!(read(&dir.join("none.flac")).is_err());
        std::fs::write(dir.join("bad.flac"), b"not music").unwrap();
        assert!(read(&dir.join("bad.flac")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
