//! Descriptions of songs and sounds, for whoever can't hear them.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use studio_core::*;
use studio_engine::listen;

use studio_engine::encode::{Source, mixdown};

use crate::state::{AppState, NotFound, effect_curves};

impl AppState {
    /// What happens in a song, bar by bar: its chords, how loud each track is, what the voice sings.
    pub async fn describe_song(&self, id: &str) -> Result<Value> {
        let _files = self.files.read().await;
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
                "sections (a guess unless set)": song.sections.iter().map(|s| format!("{}: bars {}-{}", s.name, s.bar + 1, s.bar + s.bars)).collect::<Vec<_>>(),
                "game_layers (track: level)": song.game_mix().levels,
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
        let _files = self.files.read().await;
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
            let heard = heard(&chosen.iter().map(|l| l.mix).collect::<Vec<_>>());
            let sources: Vec<Source> = chosen
                .iter()
                .zip(heard)
                .map(|(l, heard)| match whole {
                    true => Source { path: l.path.clone(), mix: l.mix, heard, curves: song.curves(&l.name) },
                    // A track alone: its own sound, whatever the faders say.
                    false => Source { path: l.path.clone(), mix: TrackMix { fx: l.mix.fx, ..Default::default() }, heard: true, curves: effect_curves(&song.automation, &l.name) },
                })
                .collect();
            let master = Source { path: Default::default(), mix: song.master, heard: true, curves: song.curves(MASTER) };
            let audio = match sources.iter().any(|s| s.heard) {
                true => Some(listen::Audio { frames: mixdown(&sources, whole.then_some(&master), &song.grid())?, rate: SAMPLE_RATE as f32 }),
                false => None,
            };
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
