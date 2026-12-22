//! Descriptions of songs and sounds, for whoever can't hear them.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use studio_core::*;
use studio_engine::listen;

use crate::state::{AppState, NotFound};

impl AppState {
    /// What happens in a song, bar by bar: its chords, how loud each track is, what the voice sings.
    pub async fn describe_song(&self, id: &str) -> Result<Value> {
        let song = self.song(id).await.ok_or_else(|| NotFound(format!("no such song: {id}")))?;
        tokio::task::spawn_blocking(move || {
            let grid = song.grid();
            let bars = listen::bar_times(&grid, song.duration_secs);
            let mut tracks = serde_json::Map::new();
            let mut pitched: Option<listen::Audio> = None;
            for l in song.layers() {
                let audio = listen::load(&l.path)?;
                tracks.insert(l.name.clone(), json!({"energy": listen::energy(&audio, &bars), "mix": l.mix}));
                // Harmony: the instruments with pitch. Our own notes only if they are heard.
                let stem = song.tracks.iter().any(|t| t.name == l.name);
                let drums = l.name == "drums" || song.midi.iter().any(|m| m.name == l.name && (m.drums || l.mix.mute));
                if !drums && (l.name != "vocals" || !stem) {
                    match &mut pitched {
                        Some(p) => p.add(&audio, [1.0; 2]),
                        None => pitched = Some(audio),
                    }
                }
            }
            let chords = pitched.map(|p| listen::chords(&p, &bars)).unwrap_or_default();
            let mut out = json!({
                "song_id": song.id, "title": song.title, "duration_secs": song.duration_secs, "key": song.key(),
                "bpm": grid.bpm, "beats_per_bar": grid.per_bar, "bars": bars.len(),
                "steady_beat": song.beats.is_some(),
                "chords (one per bar, 4 bars per group)": chords.chunks(4).map(|c| c.join(" ")).collect::<Vec<_>>().join(" | "),
                "energy": "one digit per bar, from 0 silent to 9 as loud as that track gets",
                "tracks": tracks,
            });
            if let SongSource::Generated { request, plan, .. } = &song.source {
                out["asked_for"] = json!(request.caption);
                out["lyrics"] = json!(request.lyrics);
                out["model_plan"] = json!(plan["caption"]);
            }
            Ok(out)
        })
        .await?
    }

    /// What a track, or the whole mix (`track` None), sounds like, in a range of seconds.
    pub async fn describe_sound(&self, id: &str, track: Option<&str>, range: Option<(f64, f64)>) -> Result<Value> {
        let song = self.song(id).await.ok_or_else(|| NotFound(format!("no such song: {id}")))?;
        let layers = song.layers();
        let chosen = match track {
            Some(t) => {
                let name = song.midi.iter().find(|m| m.id == t).map_or(t, |m| &m.name).to_string();
                let l = layers.iter().find(|l| l.name == name);
                vec![l.with_context(|| format!("no track {name:?}: there are {:?}", layers.iter().map(|l| &l.name).collect::<Vec<_>>()))?.clone()]
            }
            None => layers,
        };
        let whole = track.is_none();
        tokio::task::spawn_blocking(move || {
            let gains = mix_gains(&chosen.iter().map(|l| l.mix).collect::<Vec<_>>());
            let mut audio: Option<listen::Audio> = None;
            for (l, gain) in chosen.iter().zip(gains) {
                // A track alone: its own sound, whatever the faders say.
                let gain = if whole { gain } else { [1.0; 2] };
                if gain == [0.0; 2] {
                    continue;
                }
                let mut a = listen::load(&l.path)?;
                studio_synth::chain::apply(&mut a.frames, &l.mix.fx, 60.0 / song.grid().bpm);
                let sum = audio.get_or_insert_with(|| listen::Audio { frames: vec![], rate: a.rate });
                sum.add(&a, gain);
            }
            let (from, to) = range.unwrap_or((0.0, song.duration_secs));
            let sound = audio.and_then(|a| listen::sound(&a, from, to));
            Ok(match sound {
                Some(s) => json!(s),
                None => json!({"silent": true}),
            })
        })
        .await?
    }
}
