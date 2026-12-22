//! What Studio takes for the sections of a song: `cargo run --release --example sections -- <song folder>`.
use studio_engine::{listen, structure};
fn main() -> anyhow::Result<()> {
    for dir in std::env::args().skip(1).map(std::path::PathBuf::from) {
        let song: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("song.json"))?)?;
        let audio = listen::load(&dir.join(song["audio"].as_str().unwrap_or("audio.flac")))?;
        let voice = listen::load(&dir.join("stems/vocals.flac")).ok();
        let beats: studio_core::Beats = serde_json::from_value(song["beats"].clone())?;
        let secs = audio.frames.len() as f64 / audio.rate as f64;
        let bars = listen::bar_times(&beats, secs);
        println!("{} ({} bars)\n  mix    {}\n  voice  {}", song["title"], bars.len(), listen::energy(&audio, &bars), voice.as_ref().map(|v| listen::energy(v, &bars)).unwrap_or_default());
        println!("  {}", structure::find(&audio, voice.as_ref(), &bars).iter().map(|s| format!("{} {}-{}", s.name, s.bar + 1, s.bar + s.bars)).collect::<Vec<_>>().join(" | "));
    }
    Ok(())
}
