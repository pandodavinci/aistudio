//! Settings that change over the song, drawn as a curve right under the track's waveform.
use crate::view::{btn, chip, label, time_box};
use crate::State;
use rune::tok::{self, type_};
use rune::{Color, Drag, El, LineCap, Phase, Shape, Tx, canvas, col, el, row, text};
use studio_core::*;

const H: f32 = 84.0;
/// Offered first; the rest of the effects follow.
const COMMON: [&str; 6] = ["volume", "pan", "high_cut", "low_cut", "echo", "reverb"];

/// Slider position 0..1 of a value of `param`, and back.
fn position(param: &str, v: f32) -> f32 {
    let Some((min, max, log)) = Automation::limits(param) else { return 0.0 };
    let v = v.clamp(min, max);
    if log { (v / min).ln() / (max / min).ln() } else { (v - min) / (max - min) }
}
fn value(param: &str, p: f32) -> f32 {
    let Some((min, max, log)) = Automation::limits(param) else { return 0.0 };
    let p = p.clamp(0.0, 1.0);
    if log { min * (max / min).powf(p) } else { min + p * (max - min) }
}

impl State {
    pub fn toggle_curve(&mut self, i: usize) {
        let Some(name) = self.lanes.get(i).map(|l| l.name.clone()) else { return };
        let open = self.curve_open.take();
        if open.is_none_or(|(t, _)| t != name) {
            // The one it has already, if any.
            let param = self.song().and_then(|s| s.curves(&name).first().map(|c| c.param.clone())).unwrap_or("volume".into());
            self.curve_open = Some((name, param));
        }
        self.sync_lanes();
    }

    pub fn set_curve(&mut self, new: Automation) {
        let Some(id) = self.sel.clone() else { return };
        let Some(song) = self.songs.iter_mut().find(|s| s.id == id) else { return };
        self.curves_unsaved.insert((new.track.clone(), new.param.clone()));
        song.set_curve(new);
        self.mix_changed();
    }

    /// A drag over the curve: takes the point under the mouse or makes one; a double click removes it.
    fn drag_curve(&mut self, d: &Drag) {
        let (Some((track, param)), Some(song)) = (self.curve_open.clone(), self.song()) else { return };
        let (len, grid) = (song.duration_secs, song.grid());
        let (x, y) = ((d.x / d.w.max(1.0)).clamp(0.0, 1.0), (d.y / d.h.max(1.0)).clamp(0.0, 1.0));
        let mut points = song.automation.iter().find(|a| a.track == track && a.param == param).map(|a| a.points.clone()).unwrap_or_default();
        let mut beat = grid.at(x as f64 * len);
        if self.snap && song.beats.is_some() { beat = beat.round(); }
        let v = value(&param, 1.0 - y);
        match d.phase {
            Phase::Down => {
                let near = |p: &(f64, f32)| {
                    let px = (grid.secs(p.0) / len) as f32 * d.w;
                    let py = (1.0 - position(&param, p.1)) * d.h;
                    (px - d.x).hypot(py - d.y)
                };
                let hit = (0..points.len()).filter(|i| near(&points[*i]) < 9.0).min_by(|a, b| near(&points[*a]).total_cmp(&near(&points[*b])));
                match hit {
                    Some(i) if d.clicks >= 2 => { points.remove(i); self.curve_grab = None; }
                    Some(i) => { self.curve_grab = Some(i); return; }
                    None => {
                        let i = points.partition_point(|p| p.0 <= beat);
                        points.insert(i, (beat, v));
                        self.curve_grab = Some(i);
                    }
                }
            }
            Phase::Move | Phase::Up => {
                let Some(i) = self.curve_grab.filter(|i| *i < points.len()) else { return };
                if d.phase == Phase::Up { self.curve_grab = None; }
                // A click without a move leaves the point where it is.
                if d.phase == Phase::Up && (d.x - d.start_x).abs() < 1.0 && (d.y - d.start_y).abs() < 1.0 { return; }
                // Points keep their order.
                let after = i.checked_sub(1).map_or(f64::NEG_INFINITY, |j| points[j].0);
                let before = points.get(i + 1).map_or(f64::INFINITY, |p| p.0);
                points[i] = (beat.max(after).min(before), v);
            }
        }
        self.set_curve(Automation { track, param, points });
    }
}

/// The curve under a lane, on the same time line.
pub fn panel(s: &State, song: &Song, color: Color) -> Option<El> {
    let (track, param) = s.curve_open.as_ref()?;
    let t = tok::theme(true);
    let curves = song.curves(track);
    let has = |p: &str| curves.iter().any(|c| c.param == p);
    let mut choose = row().gap(5.0).items_center().child(label("Changes over time").w(HEADER - 4.0));
    for p in COMMON {
        let name = p.replace('_', " ");
        // A dot: there is a curve.
        choose = choose.child(pick(p, &if has(p) { format!("• {name}") } else { name }, p == param));
    }
    let mut more = row().gap(5.0).items_center().child(el().w(HEADER - 4.0));
    for p in Fx::PARAMS.iter().map(|p| p.key).filter(|p| !COMMON.contains(p) && !["mid_hz", "attack", "release", "echo_beats", "reverb_size", "ratio"].contains(p)) {
        let name = p.replace('_', " ");
        more = more.child(pick(p, &if has(p) { format!("• {name}") } else { name }, p == param));
    }
    let points = curves.iter().find(|c| &c.param == param).map(|c| c.points.clone()).unwrap_or_default();
    let now = points.first().map(|_| String::new()).unwrap_or("click to add points; double-click one to remove it".into());
    let (len, grid) = (song.duration_secs.max(0.001), song.grid());
    let at = |p: &(f64, f32)| [(grid.secs(p.0) / len) as f32 * crate::VB_W, (1.0 - position(param, p.1)) * (H - 8.0) + 4.0];
    let mut shape = Shape::new();
    if let (Some(first), Some(last)) = (points.first(), points.last()) {
        // The value holds before the first and after the last point. Curves of frequencies are
        // straight here, as the slider and the ear have them.
        let mut line = vec![[0.0, at(first)[1]]];
        line.extend(points.iter().map(&at));
        line.push([crate::VB_W, at(last)[1]]);
        for w in line.windows(2) {
            shape = shape.fill(vec![[w[0][0], H], w[0], w[1], [w[1][0], H]], color.alpha(0.15)).line(w[0], w[1], 1.6, LineCap::Round, color);
        }
        for p in &points {
            let [x, y] = at(p);
            shape = shape.fill(vec![[x - 2.6, y - 4.0], [x + 2.6, y - 4.0], [x + 2.6, y + 4.0], [x - 2.6, y + 4.0]], Color::WHITE);
        }
    }
    let side = col().w(HEADER).gap(4.0).padding(6.0).fill(t.card)
        .child(text(param.replace('_', " ")).font(type_::LABEL).color(color))
        .child(row().gap(4.0)
            .child(btn("curve-clear".into(), "Clear").px(6.0).py(1.0).on_press(|s: &mut State| {
                if let Some((track, param)) = s.curve_open.clone() { s.set_curve(Automation { track, param, points: vec![] }); }
            }))
            .child(btn("curve-close".into(), "Done").px(6.0).py(1.0).on_press(|s: &mut State| { s.curve_open = None; s.sync_lanes(); })));
    let area = time_box("curve-back".into(), song, el().w_full().h(H), H, s).grow(1.0).w(0.0)
        .child(el().key("curve").cursor(rune::Cursor::Crosshair).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .child(canvas(shape.view_box(crate::VB_W, H)).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)))
            .child(label(now).px(8.0).py(4.0))
            .on_drag(|s: &mut State, d: &mut Drag, _: &mut Tx| s.drag_curve(d)));
    Some(col().key("curve-panel").gap(5.0).padding(6.0).radius(6.0).border(1.0, color.alpha(0.6))
        .child(choose).child(more).child(row().gap(4.0).h(H).child(side).child(area)))
}

/// As the lanes, less the padding of the panel.
const HEADER: f32 = crate::HEADER_W - 6.0;

fn pick(param: &'static str, name: &str, on: bool) -> El {
    chip(format!("curve-p/{param}"), name, on).px(6.0).py(1.0).on_press(move |s: &mut State| {
        if let Some(c) = &mut s.curve_open { c.1 = param.to_string(); }
    })
}
