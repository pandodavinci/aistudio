//! The effects of one track: presets, an EQ curve and a slider for every number. Heard at once: the
//! player runs the same code as the export.
use crate::editor::knob_with;
use crate::view::{btn, chip, label};
use crate::State;
use rune::tok::{self, type_};
use rune::{Color, El, LineCap, Shape, canvas, col, el, row, text};
use studio_core::*;

impl State {
    pub fn toggle_effects(&mut self, i: usize) {
        let Some(name) = self.lanes.get(i).map(|l| l.name.clone()) else { return };
        if self.fx_open.as_ref() == Some(&name) { self.close_effects(); } else { self.open_effects(&name); }
    }

    /// By name, or by id for a MIDI track.
    pub fn open_effects(&mut self, track: &str) {
        self.close_editor();
        if track == AUDIO_LAYER && self.song().is_some_and(|s| !s.is_split()) {
            self.fx_open = Some(track.to_string());
            self.sync_lanes();
        }
        let lane = self.lanes.iter().find(|l| l.name == track || l.midi.as_deref() == Some(track)).map(|l| l.name.clone());
        let name = if track == MASTER { Some(track.to_string()) } else { lane };
        let Some(name) = name else { return };
        log!("effects of {name} opened");
        self.fx_open = Some(name);
        self.fx_bypass = false;
        self.apply_gains();
    }

    pub fn close_effects(&mut self) {
        if self.fx_open.take().is_none() { return; }
        self.fx_bypass = false;
        self.sync_lanes();
        self.apply_gains();
    }

    /// Of the track whose panel is open.
    fn change_fx(&mut self, f: impl FnOnce(&mut Fx)) {
        // Turning a knob while comparing: hear what it does.
        self.fx_bypass = false;
        let Some(name) = self.fx_open.clone() else { return };
        self.change_mix_of(&name, |m| f(&mut m.fx));
    }
}

const LOW: f32 = 20.0;
const HIGH: f32 = 20_000.0;
const RANGE: f32 = 18.0;

/// What the EQ does over all frequencies, from 20 Hz to 20 kHz.
fn curve(fx: &Fx, color: Color) -> El {
    const W: f32 = 400.0;
    const H: f32 = 90.0;
    let t = tok::theme(true);
    let hz = |i: usize| LOW * (HIGH / LOW).powf(i as f32 / 100.0);
    let x = |hz: f32| (hz / LOW).ln() / (HIGH / LOW).ln() * W;
    let y = |db: f32| (H / 2.0 - db / RANGE * H / 2.0).clamp(1.0, H - 1.0);
    let mut shape = Shape::new();
    for f in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] {
        let strong = [100.0, 1000.0, 10_000.0].contains(&f);
        shape = shape.line([x(f), 0.0], [x(f), H], 0.7, LineCap::Butt, Color::WHITE.alpha(if strong { 0.2 } else { 0.07 }));
    }
    for db in [-12.0, -6.0, 6.0, 12.0] { shape = shape.line([0.0, y(db)], [W, y(db)], 0.7, LineCap::Butt, Color::WHITE.alpha(0.06)); }
    shape = shape.line([0.0, y(0.0)], [W, y(0.0)], 0.8, LineCap::Butt, Color::WHITE.alpha(0.25));
    let at: Vec<f32> = (0..=100).map(hz).collect();
    let points: Vec<[f32; 2]> = studio_synth::chain::eq_curve(fx, &at).iter().zip(&at).map(|(db, hz)| [x(*hz), y(*db)]).collect();
    for p in points.windows(2) {
        shape = shape.fill(vec![[p[0][0], y(0.0)], p[0], p[1], [p[1][0], y(0.0)]], color.alpha(0.22));
        shape = shape.line(p[0], p[1], 2.0, LineCap::Round, color);
    }
    let marks = row().w(W).child(label("20 Hz").grow(1.0)).child(label("1 kHz").grow(1.0)).child(label("20 kHz"));
    col().gap(2.0).child(el().w(W).h(H).radius(4.0).fill(t.bg).child(canvas(shape.view_box(W, H)).w(W).h(H))).child(marks)
}

pub fn panel(s: &State, song: &Song, name: &str, color: Color) -> El {
    let t = tok::theme(true);
    let fx = song.mixes().into_iter().find(|(n, _)| n == name).map(|(_, m)| m.fx).unwrap_or_default();
    let whole = name == MASTER;
    let moving: Vec<String> = song.curves(name).iter().filter(|c| c.param != "volume" && c.param != "pan").map(|c| c.param.replace('_', " ")).collect();
    let head = row().gap(8.0).items_center()
        .child(text(if whole { "Effects · the whole mix".to_string() } else { format!("Effects · {name}") }).font(type_::BODY).color(color))
        .child(label(if moving.is_empty() { String::new() } else { format!("changing over time: {}", moving.join(", ")) }))
        .child(el().grow(1.0))
        .child(chip("fx-bypass".into(), if s.fx_bypass { "Off: comparing" } else { "Compare without" }, s.fx_bypass)
            .on_press(|s: &mut State| { s.fx_bypass = !s.fx_bypass; s.apply_gains(); }))
        .child(btn("fx-reset".into(), "Remove effects").on_press(|s: &mut State| s.change_fx(|f| *f = Fx::default())))
        .child(btn("fx-close".into(), "Done").on_press(|s: &mut State| s.close_effects()));
    let mut presets = row().gap(6.0).items_center().child(label("Presets").w(60.0));
    for (name, preset) in if whole { Fx::master_presets() } else { Fx::presets() } {
        presets = presets.child(chip(format!("fx-preset/{name}"), name, fx == preset).px(6.0)
            .on_press(move |s: &mut State| s.change_fx(|f| *f = preset)));
    }
    let group = |title: &str, keys: &[&str]| {
        let mut knobs = row().gap(10.0);
        for p in Fx::PARAMS.iter().filter(|p| keys.contains(&p.key)) {
            knobs = knobs.child(knob_with(format!("fx-k/{}", p.key), p, (p.get)(&fx), move |s, v, _| s.change_fx(|f| *(p.get_mut)(f) = settle(p.key, v))));
        }
        col().gap(4.0).child(text(title.to_string()).font(type_::LABEL).color(color)).child(knobs)
    };
    col().key("effects").gap(10.0).padding(10.0).radius(6.0).fill(t.card).border(1.0, color.alpha(0.6))
        .child(head).child(presets)
        .child(row().gap(16.0).flex_wrap().child(curve(&fx, color))
            .child(col().gap(10.0).child(group("EQUALIZER", &["low_cut", "low", "mid"])).child(group("", &["mid_hz", "high", "high_cut"]))))
        .child(row().gap(28.0).flex_wrap().child(group("COMPRESSOR", &["threshold", "ratio", "attack", "release"])).child(group("COLOUR", &["warmth", "width", "level"])))
        .child(row().gap(28.0).child(group("ECHO", &["echo", "echo_beats", "echo_repeat"])).child(group("REVERB", &["reverb", "reverb_size"])))
}

/// Gains stick to 0, width to 1, echoes to quarters of a beat: hard to hit by hand.
fn settle(key: &str, v: f32) -> f32 {
    match key {
        "low" | "mid" | "high" | "level" if v.abs() < 0.5 => 0.0,
        "threshold" if v > -1.0 => 0.0,
        "width" if (v - 1.0).abs() < 0.05 => 1.0,
        "low_cut" if v < 22.0 => 20.0,
        "high_cut" if v > 18_500.0 => 20_000.0,
        "echo" | "reverb" | "warmth" if v < 0.02 => 0.0,
        "echo_beats" => (v * 4.0).round() / 4.0,
        _ => v,
    }
}
