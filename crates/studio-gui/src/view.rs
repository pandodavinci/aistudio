use crate::{api, mm, State, HEADER_W, LANE_H};
use rune::tok::{self, type_};
use rune::{Color, Cx, Drag, El, FileDialogOptions, LineCap, ScrollSpec, Shape, Tx, TextEdit, canvas, canvas_live, col, el, memo, row, text, text_input};
use studio_core::*;

const PALETTE: [Color; 6] = [
    Color { r: 0.95, g: 0.45, b: 0.45, a: 1.0 }, Color { r: 0.95, g: 0.75, b: 0.35, a: 1.0 },
    Color { r: 0.45, g: 0.85, b: 0.5, a: 1.0 }, Color { r: 0.4, g: 0.7, b: 0.95, a: 1.0 },
    Color { r: 0.75, g: 0.55, b: 0.95, a: 1.0 }, Color { r: 0.7, g: 0.7, b: 0.75, a: 1.0 },
];
const GREEN: Color = Color { r: 0.3, g: 0.85, b: 0.45, a: 1.0 };
const RED: Color = Color { r: 0.95, g: 0.4, b: 0.4, a: 1.0 };

pub fn btn(key: String, label: &str) -> El {
    let t = tok::theme(true);
    el().key(key).role("button").label(label.to_string()).focusable(true).px(10.0).py(5.0).radius(6.0)
        .fill(t.card).border(1.0, t.card_border).hover(t.hover).press(t.press).center()
        .child(text(label).font(type_::LABEL).color(t.text))
}
pub fn label(s: impl Into<String>) -> El { text(s.into()).font(type_::LABEL).color(tok::theme(true).text_secondary) }

fn field(e: &rune::TextEdit, key: &str, ph: &str) -> El {
    let t = tok::theme(true);
    text_input(e, type_::BODY).key(key).label(ph.to_string()).placeholder(ph, t.text_secondary).color(t.text)
        .px(8.0).py(6.0).radius(6.0).fill(t.card).border(1.0, t.card_border)
}

fn bar(frac: f32, w: f32, color: Color) -> El {
    let t = tok::theme(true);
    el().w(w).h(6.0).radius(3.0).fill(t.control_off)
        .child(el().w(w * frac.clamp(0.0, 1.0)).h(6.0).radius(3.0).fill(color))
}

fn slider(key: String, v: f32, on: impl Fn(&mut State, f32) + 'static) -> El {
    let t = tok::theme(true);
    el().key(key).w(100.0).h(16.0).radius(4.0).fill(t.control_off).cursor(rune::Cursor::Pointer)
        .child(el().w(100.0 * v).h(16.0).radius(4.0).fill(tok::accent(0, true)))
        .on_drag(move |s: &mut State, d: &mut Drag, _: &mut Tx| on(s, (d.x / d.w.max(1.0)).clamp(0.0, 1.0)))
}

/// -1 (left) to 1 (right), filled from the middle. Sticks to the centre.
fn pan_slider(key: String, pan: f32, on: impl Fn(&mut State, f32) + 'static) -> El {
    const W: f32 = 64.0;
    let t = tok::theme(true);
    let (from, w) = (W / 2.0 * (1.0 + pan.min(0.0)), W / 2.0 * pan.abs());
    el().key(key).label("pan".to_string()).w(W).h(16.0).radius(4.0).fill(t.control_off).cursor(rune::Cursor::Pointer)
        .child(row().h(16.0).child(el().w(from)).child(el().w(w.max(2.0)).h(16.0).fill(tok::accent(0, true))))
        .on_drag(move |s: &mut State, d: &mut Drag, _: &mut Tx| {
            let p = (d.x / d.w.max(1.0)).clamp(0.0, 1.0) * 2.0 - 1.0;
            on(s, if p.abs() < 0.1 { 0.0 } else { p })
        })
}

fn generate_panel(s: &State) -> El {
    let t = tok::theme(true);
    let sel_name = s.music_models.iter().find(|m| Some(&m.id) == s.model_sel.as_ref()).map(|m| m.name.clone())
        .unwrap_or_else(|| "(no model)".into());
    let mut picker = col().gap(2.0).child(
        btn("model-pick".to_string(), &format!("Model: {sel_name} ▾")).on_press(|s: &mut State| s.model_menu = !s.model_menu));
    if s.model_menu {
        for m in &s.music_models {
            let id = m.id.clone();
            let mut b = btn(format!("model/{}", m.id), &m.name);
            if m.available {
                b = b.on_press(move |s: &mut State| { s.model_sel = Some(id.clone()); s.model_menu = false; });
            } else { b = b.opacity(0.4); }
            picker = picker.child(b);
        }
    }
    let left = col().grow(1.0).gap(6.0)
        .child(field(&s.caption, "caption", "Caption: style / description of the music").on_edit(|s: &mut State| &mut s.caption).single_line())
        // Grows to 8 lines, then scrolls inside (long lyrics must not push the page away).
        .child(rune::auto_grow(
            field(&s.lyrics, "lyrics", "Lyrics ([Verse] / [Chorus]…), empty = instrumental")
                .return_inserts_newline(true).on_edit(|s: &mut State| &mut s.lyrics),
            3, 8))
        .child(match active_generate(s) {
            Some(j) => row().gap(10.0).items_center().child(status_line(s)).child(cancel_btn(s, j)),
            None => status_line(s),
        });
    let right = col().w(300.0).gap(6.0)
        .child(row().gap(6.0)
            .child(field(&s.duration, "duration", "secs").w(70.0).on_edit(|s: &mut State| &mut s.duration).single_line())
            .child(field(&s.bpm, "bpm", "bpm").w(70.0).on_edit(|s: &mut State| &mut s.bpm).single_line())
            .child(field(&s.key, "key", "key (A minor)").grow(1.0).on_edit(|s: &mut State| &mut s.key).single_line()))
        .child(picker)
        .child(row().gap(8.0).items_center()
            .child(el().key("then-split").role("switch").label("then split").checked(s.then_split).focusable(true)
                .size(18.0, 18.0).radius(4.0).border(1.0, t.card_border)
                .fill(if s.then_split { tok::accent(0, true) } else { t.card })
                .on_press(|s: &mut State| s.then_split = !s.then_split))
            .child(label("split into tracks after")))
        .child(row().gap(8.0)
            .child({
                let busy = s.generating();
                let b = btn("generate".to_string(), if busy { "Generating…" } else { "Generate" });
                if busy { b.opacity(0.5) } else { b.on_press(|s: &mut State| s.generate()) }
            }));
    row().gap(12.0).padding(10.0).fill(t.card).child(left).child(right)
}

/// The newest queued or running generate job, ours or an agent's.
fn active_generate(s: &State) -> Option<&Job> {
    s.jobs.iter().find(|j| matches!(j.spec, JobSpec::Generate(_) | JobSpec::Retake { .. }) && matches!(j.status, JobStatus::Queued | JobStatus::Running))
}

/// Stops this job. Until it has stopped (a few seconds) it says so and can't be clicked.
fn cancel_btn(s: &State, j: &Job) -> El {
    let id = j.id.clone();
    let busy = s.cancelling.contains(&id);
    let b = btn(format!("cancel/{id}"), if busy { "Cancelling…" } else { "Cancel" });
    if busy { b.opacity(0.5) } else { b.on_press(move |s: &mut State| s.cancel_job(&id)) }
}

/// One line under the prompt: what is happening right now, always visible.
fn status_line(s: &State) -> El {
    let t = tok::theme(true);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (msg, color) = if let Some(j) = active_generate(s) {
        let secs = now.saturating_sub(j.created_at);
        let stage = match j.stage.as_str() {
            "loading model" => "loading the model into the GPU (first time ~2 min)".to_string(),
            "music" => "composing".to_string(),
            "plan" => "planning the song".to_string(),
            other => other.to_string(),
        };
        let pct = j.progress.map(|p| format!(" {:.0}%", p * 100.0)).unwrap_or_default();
        let status = if j.status == JobStatus::Queued { "queued".to_string() } else { format!("{stage}{pct}") };
        (format!("● Generating: {status} · {}:{:02}", secs / 60, secs % 60), GREEN)
    } else if let Some(t0) = s.sending {
        (format!("● Sending to server… {}s", t0.elapsed().as_secs()), GREEN)
    } else if !s.online {
        ("○ Server offline: start studiod (scripts/run.sh starts both)".to_string(), RED)
    } else if s.notice.contains("failed") || s.notice.contains("empty") || s.notice.contains("offline") {
        (s.notice.clone(), RED)
    } else if let Some(j) = s.jobs.iter().find(|j| matches!(j.spec, JobSpec::Generate(_) | JobSpec::Retake { .. })) {
        match j.status {
            JobStatus::Done => ("✓ Last generation done: it is at the top of Songs".to_string(), t.text_secondary),
            JobStatus::Failed => (format!("✗ Last generation failed: {}", j.error.clone().unwrap_or_default()), RED),
            JobStatus::Cancelled => ("Last generation was cancelled".to_string(), t.text_secondary),
            _ => (String::new(), t.text_secondary),
        }
    } else {
        ("Ready. Describe the music, then Generate.".to_string(), t.text_secondary)
    };
    text(msg).key("status-line").font(type_::LABEL).color(color).truncate()
}


fn check(key: &str, on: bool, lab: &str, f: impl Fn(&mut State) + 'static) -> El {
    let t = tok::theme(true);
    row().gap(8.0).items_center()
        .child(el().key(key.to_string()).role("switch").label(lab.to_string()).checked(on).focusable(true)
            .size(18.0, 18.0).radius(4.0).border(1.0, t.card_border)
            .fill(if on { tok::accent(0, true) } else { t.card })
            .on_press(move |s: &mut State| f(s)))
        .child(label(lab.to_string()))
}

fn sidebar(s: &State) -> El {
    let t = tok::theme(true);
    let mut list = col().gap(4.0);
    if s.songs.is_empty() { list = list.child(label("No songs yet: generate one or import a file")); }
    for g in &s.songs {
        let sel = s.sel.as_deref() == Some(&g.id);
        let id = g.id.clone();
        let mark = if g.is_split() { "  ▤" } else { "" };
        let mut c = col().key(format!("song/{}", g.id)).gap(2.0).padding(6.0).radius(6.0)
            .fill(if sel { t.hover } else { t.card }).cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut State| s.select(id.clone()))
            .child(text(format!("{} {}", if sel { "●" } else { "○" }, g.title)).font(type_::LABEL).color(t.text).truncate())
            .child(label(format!("{}{mark}", mm(g.duration_secs))));
        if let Some(j) = s.split_job(&g.id) {
            c = c.child(text(format!("splitting… {}{}", j.stage, j.progress.map(|p| format!(" {:.0}%", p * 100.0)).unwrap_or_default()))
                .font(type_::LABEL).color(GREEN).truncate());
        } else if s.split_sending.as_ref().is_some_and(|(id, _)| *id == g.id) {
            c = c.child(text("splitting… starting").font(type_::LABEL).color(GREEN));
        }
        list = list.child(c);
    }
    let mut import = col().gap(6.0).padding(8.0).radius(6.0).fill(t.card)
        .child(text("Import file").font(type_::LABEL).color(t.text))
        .child(field(&s.import_path, "import-path", "/path/to/audio.flac").on_edit(|s: &mut State| &mut s.import_path).single_line())
        .child(check("import-split", s.import_split, "split into tracks", |s| s.import_split = !s.import_split))
        .child(row().gap(6.0)
            .child(btn("import-browse".to_string(), "Browse…").on_press(|_: &mut State, tx: &mut Tx| {
                let o = FileDialogOptions { title: "Import audio".into(), ..Default::default() };
                tx.open_files(o, |s: &mut State, r, _| match r {
                    Ok(Some(files)) => if let Some(f) = files.first() { s.import_path = TextEdit::new(f.display().to_string()); },
                    Ok(None) => {}
                    Err(e) => s.notice = format!("dialog: {e}"),
                });
            }))
            .child(btn("import".to_string(), "Import").on_press(|s: &mut State| s.import_now())));
    let active = |j: &&Job| matches!(j.status, JobStatus::Queued | JobStatus::Running);
    for j in s.jobs.iter().filter(active) {
        let JobSpec::Import(r) = &j.spec else { continue };
        let name = r.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let pct = j.progress.map(|p| format!(" {:.0}%", p * 100.0)).unwrap_or_default();
        import = import.child(row().gap(6.0).items_center()
            .child(text(format!("{name}: {}{pct}", j.stage)).font(type_::LABEL).color(GREEN).truncate().grow(1.0).w(0.0))
            .child(cancel_btn(s, j)));
    }
    col().w(280.0).h_full().min_h(0.0).padding(10.0).gap(8.0).fill(t.bg)
        .child(text("Songs").font(type_::TITLE).color(t.text))
        .child(col().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(list))
        .child(import)
}

/// Bar lines over a waveform (every fourth is stronger), and the loop.
fn grid_overlay(s: &State, song: &Song, h: f32, beat_lines: bool) -> El {
    let len = song.duration_secs.max(0.001);
    let x = |secs: f64| (secs / len) as f32 * crate::VB_W;
    let mut shape = Shape::new();
    if let Some((a, b)) = s.loop_range {
        let (a, b) = (x(a), x(b));
        shape = shape.fill(vec![[a, 0.0], [b, 0.0], [b, h], [a, h]], tok::accent(0, true).alpha(if beat_lines { 0.55 } else { 0.18 }));
    }
    if let Some(g) = song.beats {
        // Beats only where there is room for them.
        let step = if beat_lines && g.at(len) < 250.0 { 1.0 } else { g.per_bar as f64 };
        let mut beat = if step == 1.0 { g.at(0.0).ceil() } else { 0.0 };
        while g.secs(beat) < len {
            let bar = beat.rem_euclid(g.per_bar as f64) == 0.0;
            let strong = beat.rem_euclid(4.0 * g.per_bar as f64) == 0.0;
            let (top, a) = if strong { (0.0, 0.30) } else if bar { (if beat_lines { h * 0.4 } else { 0.0 }, 0.14) } else { (h * 0.7, 0.14) };
            shape = shape.line([x(g.secs(beat)), top], [x(g.secs(beat)), h], if beat_lines { 1.0 } else { 0.6 }, LineCap::Butt, Color::WHITE.alpha(a));
            beat += step;
        }
    }
    canvas(shape.view_box(crate::VB_W, h))
}

/// The ruler over the waveforms: drag = loop that part, click = no loop.
fn ruler(s: &State, song: &Song) -> El {
    let t = tok::theme(true);
    let mut head = row().w(HEADER_W).gap(4.0).px(6.0).items_center();
    if let Some(g) = song.beats {
        head = head.child(label(format!("{:.1} bpm", g.bpm)).w(68.0))
            .child(btn("bar-left".to_string(), "◀").px(5.0).py(1.0).label("move bar lines one beat left".to_string()).on_press(|s: &mut State| s.shift_bars(-1.0)))
            .child(btn("bar-right".to_string(), "▶").px(5.0).py(1.0).label("move bar lines one beat right".to_string()).on_press(|s: &mut State| s.shift_bars(1.0)))
            .child(chip("snap".to_string(), "Snap", s.snap).px(5.0).py(1.0).on_press(|s: &mut State| s.snap = !s.snap));
    } else {
        head = head.child(label(if song.beats_measured { "no steady beat" } else { "measuring beat…" }));
    }
    let hint = match s.loop_range { Some((a, b)) => format!("loop {:.1} s · click to remove", b - a), None => "drag here to loop a part".to_string() };
    row().key("ruler-row").gap(4.0).h(24.0).child(head)
        .child(el().key("ruler").h(24.0).radius(4.0).fill(t.card).cursor(rune::Cursor::Pointer)
            .child(grid_overlay(s, song, 24.0, true).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)))
            .child(label(hint).px(8.0).py(4.0))
            .child(canvas_live(&s.live_playhead).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)))
            .on_drag(|s: &mut State, d: &mut Drag, _: &mut Tx| {
                let w = d.w.max(1.0);
                s.drag_loop((d.start_x / w).clamp(0.0, 1.0), (d.x / w).clamp(0.0, 1.0), d.phase == rune::Phase::Up);
            }).grow(1.0).w(0.0))
}

/// A waveform that stretches to the width of its container.
fn wave(key: &str, song: &Song, peaks: Option<std::sync::Arc<Vec<(f32, f32)>>>, h: f32, color: Color) -> El {
    match peaks {
        Some(peaks) => memo(format!("wf/{}/{key}", song.id), (), move || {
            let mid = h / 2.0;
            let n = peaks.len().max(1);
            let w = n as f32;
            let mut env: Vec<[f32; 2]> = Vec::with_capacity(2 * n);
            for (x, p) in peaks.iter().enumerate() { env.push([x as f32, mid - p.1 * (mid - 1.0)]); }
            for (x, p) in peaks.iter().enumerate().rev() { env.push([x as f32, mid - p.0 * (mid - 1.0)]); }
            canvas(Shape::new().fill(env, color).line([0.0, mid], [w, mid], 0.5, LineCap::Butt, color.alpha(0.5))
                .view_box(w, h)).w_full().h(h)
        }),
        None => el().w_full().h(h).center().child(label("loading…")),
    }
}

/// The notes of a MIDI track over time: higher = higher pitch, brighter = louder.
fn note_lane(song: &Song, m: &MidiTrack, h: f32, color: Color) -> El {
    let (g, len) = (song.grid(), song.duration_secs.max(0.001));
    // A new rendering has a new file name: the picture is redrawn then, or when the grid moves.
    let notes = m.notes.clone();
    memo(format!("notes/{}/{}/{}", m.path.display(), g.bpm, g.first), (), move || {
        let (low, high) = notes.iter().fold((127, 0), |(l, h), n| (n.pitch.min(l), n.pitch.max(h)));
        // At least an octave, so one repeated note is a thin line and not a wall.
        let rows = (high.saturating_sub(low) as f32 + 1.0).max(12.0);
        let row_h = (h - 8.0) / rows;
        let x = |beat: f64| ((g.secs(beat) / len) as f32).clamp(0.0, 1.0) * crate::VB_W;
        let mut shape = Shape::new();
        for n in &notes {
            let (a, b) = (x(n.start), x(n.start + n.duration));
            if b <= a { continue; }
            let y = h - 4.0 - (n.pitch - low) as f32 * row_h;
            let (b, top) = (b.max(a + 0.6), y - row_h.max(2.0));
            shape = shape.fill(vec![[a, top], [b, top], [b, y], [a, y]], color.alpha(0.35 + 0.65 * n.velocity as f32 / 127.0));
        }
        canvas(shape.view_box(crate::VB_W, h)).w_full().h(h)
    })
}

/// Song content (`inner`) under the grid and the playhead; drag = seek.
pub fn time_box(key: String, song: &Song, inner: El, h: f32, s: &State) -> El {
    let t = tok::theme(true);
    el().key(key).w_full().h(h).radius(4.0).fill(t.bg).cursor(rune::Cursor::Pointer)
        .child(inner)
        .child(grid_overlay(s, song, h, false).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)))
        .child(canvas_live(&s.live_playhead).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)))
        .on_drag(|s: &mut State, d: &mut Drag, _: &mut Tx| s.seek((d.x / d.w.max(1.0)).clamp(0.0, 1.0)))
}

/// A button for tight places.
pub fn small(key: String, lab: &str) -> El { btn(key, lab).px(5.0).py(0.0) }

fn lane_view(s: &State, i: usize, song: &Song) -> El {
    let t = tok::theme(true);
    let l = &s.lanes[i];
    let color = PALETTE[i % PALETTE.len()];
    let tog = |key: String, lab: &str, on: bool, c: Color| {
        let mut b = btn(key, lab).px(8.0);
        if on { b = b.fill(c); }
        b
    };
    let midi = l.midi.as_ref().and_then(|id| song.midi.iter().find(|m| &m.id == id));
    let mut name = row().gap(4.0).items_center().child(text(l.name.clone()).font(type_::LABEL).color(color).truncate().grow(1.0).w(0.0));
    if let Some(m) = midi {
        let id = m.id.clone();
        name = name.child(small(format!("edit/{i}"), "Edit").on_press(move |s: &mut State| s.open_editor(&id, false)));
        let id = m.id.clone();
        name = name.child(small(format!("sound/{i}"), "Sound").on_press(move |s: &mut State| s.open_editor(&id, true)));
        name = name.child(small(format!("del-midi/{i}"), "×").label(format!("delete {}", l.name)).on_press(move |s: &mut State| s.delete_midi(i)));
    } else if l.name != AUDIO_LAYER {
        name = name.child(small(format!("to-midi/{i}"), if l.name == "vocals" { "→ Melody" } else { "→ MIDI" }).label(format!("write down the notes of {}", l.name)).on_press(move |s: &mut State| s.transcribe(i)));
    }
    let header = col().w(HEADER_W).gap(4.0).padding(6.0).fill(t.card)
        .child(name)
        .child(row().gap(4.0).items_center()
            .child(tog(format!("m/{i}"), "M", l.mix.mute, RED).on_press(move |s: &mut State| s.toggle_mute(i)))
            .child(tog(format!("s/{i}"), "S", l.mix.solo, GREEN).on_press(move |s: &mut State| s.toggle_solo(i)))
            .child(pan_slider(format!("pan/{i}"), l.mix.pan, move |s, p| s.change_mix(i, |m| m.pan = p)))
            .child(label(match (l.mix.pan * 100.0).round() as i32 { 0 => "C".to_string(), p if p < 0 => format!("L{}", -p), p => format!("R{p}") })))
        .child(row().gap(6.0).items_center()
            .child(slider(format!("vol/{i}"), l.mix.volume / TrackMix::MAX_VOLUME, move |s, v| {
                // Sticks to 100 %, so a fader can be put back exactly.
                let v = v * TrackMix::MAX_VOLUME;
                s.change_mix(i, |m| m.volume = if (v - 1.0).abs() < 0.05 { 1.0 } else { v });
            }))
            .child({
                let b = small(format!("fx/{i}"), "FX").label(format!("effects of {}", l.name)).on_press(move |s: &mut State| s.toggle_effects(i));
                if l.mix.fx.is_heard() { b.fill(tok::accent(0, true)) } else { b }
            })
            .child({
                let b = small(format!("auto/{i}"), "~").label(format!("changes of {} over time", l.name)).on_press(move |s: &mut State| s.toggle_curve(i));
                if song.automation.iter().any(|a| a.track == l.name) { b.fill(tok::accent(0, true)) } else { b }
            }));
    row().key(format!("lane/{i}")).gap(4.0).h(LANE_H + 12.0)
        .child(header)
        .child(time_box(format!("lane-wf/{}", l.name), song, match midi {
            Some(m) => note_lane(song, m, LANE_H + 12.0, color),
            None => wave(&l.name, song, l.loaded.as_ref().map(|ld| ld.peaks.clone()), LANE_H + 12.0, color),
        }, LANE_H + 12.0, s).grow(1.0).w(0.0))
}

fn song_view(s: &State) -> El {
    let t = tok::theme(true);
    let Some(song) = s.song() else {
        return col().grow(1.0).center().child(label("Select a song, or generate / import one"));
    };
    let origin = match &song.source {
        SongSource::Generated { retake_of: Some(of), .. } => format!("new from {}", mm(of.from_secs)),
        SongSource::Generated { .. } => "generated".to_string(),
        SongSource::Imported { file_name } => format!("imported: {file_name}"),
    };
    // Right after the title, in the accent colour: the user missed a grey button at the far right.
    let mut export_btn = btn("export-open".to_string(), if s.export_open { "Close export" } else { "Export song…" }).px(14.0)
        .on_press(|s: &mut State| { s.export_open = !s.export_open; crate::log!("export panel {}", if s.export_open { "opened" } else { "closed" }); });
    if !s.export_open { export_btn = export_btn.fill(tok::accent(0, true)); }
    let title = if s.renaming {
        row().gap(8.0).items_center()
            .child(field(&s.title_edit, "title-edit", "Song title").on_edit(|s: &mut State| &mut s.title_edit).single_line()
                .on_submit(|s: &mut State, _: &mut Tx| s.finish_rename()).w(500.0))
            .child(btn("rename-ok".to_string(), "Save").fill(tok::accent(0, true)).on_press(|s: &mut State| s.finish_rename()))
            .child(btn("rename-no".to_string(), "Cancel").on_press(|s: &mut State| s.renaming = false))
    } else {
        let mut title = row().gap(12.0).items_center()
            .child(text(song.title.clone()).font(type_::TITLE).color(t.text).truncate().max_w(600.0))
            .child(export_btn)
            .child(label(format!("{} · {origin}", mm(song.duration_secs))).truncate())
            .child(el().grow(1.0));
        if song.can_retake && !s.confirm_delete {
            // Disabled while one of ours runs, like Generate.
            let b = btn("retake".to_string(), "Retake from playhead");
            title = title.child(if s.generating() { b.opacity(0.5) } else { b.on_press(|s: &mut State| s.retake_selected()) });
        }
        if s.confirm_delete {
            title = title.child(label("Delete this song and its files?"))
                .child(btn("delete-yes".to_string(), "Delete for good").fill(RED).on_press(|s: &mut State| s.delete_selected()))
                .child(btn("delete-no".to_string(), "Keep").on_press(|s: &mut State| s.confirm_delete = false));
        } else {
            title = title
                .child(btn("rename".to_string(), "Rename").on_press(|s: &mut State, tx: &mut Tx| { s.start_rename(); tx.focus("title-edit", false); }))
                .child(btn("delete".to_string(), "Delete…").on_press(|s: &mut State| s.confirm_delete = true));
        }
        title
    };

    // Same left column as the track lanes, so every waveform starts at the same x and the
    // playhead lines up across rows.
    let mut full_head = col().w(HEADER_W).gap(4.0).padding(6.0).fill(t.card)
        .child(text("Full mix").font(type_::LABEL).color(tok::accent(0, true)));
    if !s.lanes.is_empty() {
        let b = btn("original".to_string(), if s.original { "Original ✓" } else { "Original" }).px(8.0).on_press(|s: &mut State| { let v = !s.original; s.set_original(v) });
        full_head = full_head.child(if s.original { b.fill(tok::accent(0, true)) } else { b });
    }
    let master = btn("fx-whole".to_string(), "FX of the whole mix").px(8.0).on_press(|s: &mut State| s.open_effects(MASTER));
    full_head = full_head.child(if song.master.fx.is_heard() { master.fill(tok::accent(0, true)) } else { master });
    let full = row().key("full-row").gap(4.0).h(96.0)
        .child(full_head)
        .child(time_box("full-wf".to_string(), song, wave("full", song, s.full.as_ref().map(|f| f.peaks.clone()), 96.0, tok::accent(0, true)), 96.0, s).grow(1.0).w(0.0));

    let mut tracks = col().gap(6.0).child(text("TRACKS").font(type_::LABEL).color(t.text_secondary));
    if !song.is_split() {
        let busy = s.split_job(&song.id).cloned();
        let starting = s.split_sending.as_ref().is_some_and(|(id, _)| *id == song.id);
        if let Some(j) = busy {
            let pct = j.progress.map(|p| format!(" {:.0}%", p * 100.0)).unwrap_or_default();
            let stage = if j.status == JobStatus::Queued { "queued".to_string() } else { j.stage.clone() };
            tracks = tracks.child(text(format!("Splitting… {stage}{pct}")).key("split-status").font(type_::BODY).color(GREEN))
                .child(row().gap(10.0).items_center()
                    .child(bar(j.progress.unwrap_or(0.0), 300.0, GREEN))
                    .child(cancel_btn(s, &j)));
        } else if starting {
            tracks = tracks.child(text("Splitting… starting").key("split-status").font(type_::BODY).color(GREEN));
        } else {
            tracks = tracks.child(label("No tracks yet"));
            // The newest split job of this song, if it failed, says why.
            if let Some(j) = s.jobs.iter().find(|j| matches!(&j.spec, JobSpec::Split { song_id } if *song_id == song.id)) {
                if j.status == JobStatus::Failed {
                    tracks = tracks.child(text(format!("Last split failed: {}", j.error.clone().unwrap_or_default())).font(type_::LABEL).color(RED).wrap());
                }
            }
            tracks = tracks.child(row().child(btn("split".to_string(), "Split into tracks").on_press(|s: &mut State| s.split_selected())));
        }
    }
    for j in s.jobs.iter().filter(|j| matches!(&j.spec, JobSpec::Transcribe { song_id, .. } if *song_id == song.id)).take(3) {
        let JobSpec::Transcribe { track, .. } = &j.spec else { continue };
        let pct = j.progress.map(|p| format!(" {:.0}%", p * 100.0)).unwrap_or_default();
        match j.status {
            JobStatus::Queued | JobStatus::Running => tracks = tracks.child(row().gap(10.0).items_center()
                .child(text(format!("Writing down the notes of {track}… {}{pct}", j.stage)).font(type_::BODY).color(GREEN)).child(cancel_btn(s, j))),
            JobStatus::Failed => tracks = tracks.child(text(format!("Notes of {track}: {}", j.error.clone().unwrap_or_default())).font(type_::LABEL).color(RED).wrap()),
            _ => {}
        }
    }
    if !s.lanes.is_empty() {
        if s.original { tracks = tracks.child(label("Original is playing: the tracks below are not heard (mute/solo/volume apply when Original is off)")); }
        let silent = s.lanes.iter().filter(|l| l.silent).count();
        for i in 0..s.lanes.len() {
            if s.lanes[i].silent && !s.show_silent { continue; }
            tracks = tracks.child(lane_view(s, i, song));
            if s.curve_open.as_ref().is_some_and(|c| c.0 == s.lanes[i].name)
                && let Some(p) = crate::curves::panel(s, song, PALETTE[i % PALETTE.len()])
            {
                tracks = tracks.child(p);
            }
        }
        let mut below = row().gap(8.0);
        if silent > 0 {
            let lab = if s.show_silent { format!("hide {silent} silent tracks") } else { format!("show {silent} silent tracks") };
            below = below.child(btn("silent".to_string(), &lab).on_press(|s: &mut State| s.show_silent = !s.show_silent));
        }
        if song.is_mixed() { below = below.child(btn("reset-mix".to_string(), "Reset mix").on_press(|s: &mut State| s.reset_mix())); }
        tracks = tracks.child(below);
    }
    tracks = tracks.child(row().gap(8.0)
        .child(btn("new-synth".to_string(), "+ Synth track").on_press(|s: &mut State| s.new_midi(false)))
        .child(btn("new-drums".to_string(), "+ Drum machine").on_press(|s: &mut State| s.new_midi(true))));
    let mut view = col().grow(1.0).min_h(0.0).min_w(0.0).gap(12.0).padding(10.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(title.key("song-head"));
    if s.export_open { view = view.child(export_panel(s, song)); }
    if song.beats.is_some() { view = view.child(crate::sections::strip(s, song)); }
    view = view.child(ruler(s, song)).child(full);
    if let Some(e) = &s.editor {
        let lane = s.lanes.iter().position(|l| l.midi.as_ref() == Some(&e.track)).unwrap_or(0);
        view = view.child(crate::editor::panel(s, song, e, PALETTE[lane % PALETTE.len()]));
    }
    if let Some(name) = &s.fx_open {
        let color = s.lanes.iter().position(|l| &l.name == name).map_or(tok::accent(0, true), |i| PALETTE[i % PALETTE.len()]);
        view = view.child(crate::effects::panel(s, song, name, color));
    }
    view.child(tracks.key("tracks"))
}

/// A toggle chip: highlighted when on.
pub fn chip(key: String, lab: &str, on: bool) -> El {
    let b = btn(key, lab).px(8.0);
    if on { b.fill(tok::accent(0, true)) } else { b }
}

/// Format, what to include, destination folder, Export; then the result.
fn export_panel(s: &State, song: &Song) -> El {
    let t = tok::theme(true);
    let mut formats = row().gap(6.0).items_center().child(label("Format").w(70.0));
    for f in ExportFormat::ALL {
        formats = formats.child(chip(format!("fmt/{}", f.ext()), f.label(), s.export_format == f)
            .on_press(move |s: &mut State| { s.export_format = f; crate::log!("export format {f:?}"); }));
    }
    // What you hear is what you get, "Original" toggle included.
    let mix_label = match (song.is_mixed(), s.original) { (false, _) => "Full mix", (_, false) => "Your mix", _ => "Original mix" };
    let mut what = row().gap(6.0).items_center().flex_wrap().child(label("Include").w(70.0))
        .child(chip("exp-mix".to_string(), mix_label, s.export_mix).on_press(|s: &mut State| s.export_mix = !s.export_mix));
    if song.is_split() || !song.midi.is_empty() {
        for l in song.layers().into_iter().filter(|l| l.name != AUDIO_LAYER) {
            let name = l.name;
            let on = !s.export_skip.contains(&name);
            let silent = song.tracks.iter().any(|t| t.name == name && t.peak < crate::HIDE_BELOW);
            let lab = if silent { format!("{name} (silent)") } else { name.clone() };
            what = what.child(chip(format!("exp-tr/{name}"), &lab, on).on_press(move |s: &mut State| {
                if let Some(i) = s.export_skip.iter().position(|n| *n == name) { s.export_skip.remove(i); } else { s.export_skip.push(name.clone()); }
            }));
        }
    } else {
        what = what.child(label("(split the song to export its tracks)"));
    }
    if let Some((a, b)) = s.loop_range {
        what = what.child(chip("exp-loop".to_string(), &format!("Only the loop ({:.1} s)", b - a), s.export_loop).on_press(|s: &mut State| s.export_loop = !s.export_loop));
    }
    if song.beats.is_some() && !s.export_loop {
        what = what.child(chip("exp-daw".to_string(), "For a DAW: on the grid + .mid", s.export_daw).on_press(|s: &mut State| s.export_daw = !s.export_daw));
    }
    let dest = row().gap(6.0).items_center().child(label("Folder").w(70.0))
        .child(field(&s.export_dir, "export-dir", "/path/to/folder").on_edit(|s: &mut State| &mut s.export_dir).single_line().grow(1.0).w(0.0))
        .child(btn("export-browse".to_string(), "Browse…").on_press(|s: &mut State, tx: &mut Tx| {
            // The folder is made by the first export: until then, start in the nearest one that exists.
            let dir = std::path::PathBuf::from(s.export_dir.text.trim());
            let o = FileDialogOptions { title: "Export to folder".into(), directory: dir.ancestors().find(|d| d.is_dir()).map(Into::into), ..Default::default() };
            tx.open_folder(o, |s: &mut State, r, _| match r {
                Ok(Some(d)) => s.export_dir = TextEdit::new(d.display().to_string()),
                Ok(None) => {}
                Err(e) => s.export_msg = Some(Err(format!("folder dialog: {e}"))),
            });
        }));
    let n = usize::from(s.export_mix) + song.layers().iter().filter(|l| l.name != AUDIO_LAYER && !s.export_skip.contains(&l.name)).count()
        // Each MIDI track also comes as a .mid.
        + if s.export_daw && !s.export_loop && song.beats.is_some() { song.midi.iter().filter(|m| !s.export_skip.contains(&m.name)).count() } else { 0 };
    let go_label = if s.export_busy { "Exporting…".to_string() } else { format!("Export {n} file{}", if n == 1 { "" } else { "s" }) };
    let mut go = btn("export-go".to_string(), &go_label);
    if !s.export_busy && n > 0 { go = go.fill(tok::accent(0, true)).on_press(|s: &mut State| s.export_now()); }
    let mut actions = row().gap(10.0).items_center().child(go);
    match &s.export_msg {
        Some(Ok((count, dir))) => {
            let d = dir.clone();
            actions = actions
                .child(text(format!("✓ wrote {count} file{} to {}", if *count == 1 { "" } else { "s" }, dir.display())).font(type_::BODY).color(GREEN).truncate().grow(1.0).w(0.0))
                .child(btn("export-show".to_string(), "Open folder").on_press(move |_: &mut State| api::open_folder(&d)));
        }
        Some(Err(e)) => actions = actions.child(text(format!("export failed: {e}")).font(type_::BODY).color(RED).truncate().grow(1.0).w(0.0)),
        None => {}
    }
    col().key("export-panel").gap(8.0).padding(10.0).radius(6.0).fill(t.card).border(1.0, t.card_border)
        .child(formats).child(what).child(dest).child(actions)
}

/// The player, above the tracks and outside their scroll: transport, seek bar, model state.
fn player_bar(s: &State) -> El {
    let t = tok::theme(true);
    let ms = match s.model_state { Some(ModelState::Ready) => "model: loaded in GPU", Some(ModelState::Loading) => "model: loading…",
        Some(ModelState::Unloaded) => "model: unloaded", None => "model: ?" };
    let dur = s.song().map_or("0:00".to_string(), |x| mm(x.duration_secs));
    let seek = el().key("seekbar").grow(1.0).h(14.0).radius(4.0).fill(t.control_off).cursor(rune::Cursor::Pointer)
        .child(canvas_live(&s.live_progress).w_full().h_full())
        .on_drag(|s: &mut State, d: &mut Drag, _: &mut Tx| s.seek((d.x / d.w.max(1.0)).clamp(0.0, 1.0)));
    row().gap(10.0).px(10.0).py(8.0).items_center().fill(t.card)
        .child(btn("play".to_string(), if s.playing { "❚❚" } else { "▶" }).w(44.0).on_press(|s: &mut State| s.toggle_play()))
        .child(btn("to-start".to_string(), "⏮").w(40.0).on_press(|s: &mut State| s.to_start()))
        .child(text("0:00").key("clock").w(40.0).font(type_::BODY).color(t.text).live_text(&s.live_time))
        .child(seek)
        .child(text(dur).w(40.0).font(type_::BODY).color(t.text_secondary))
        .child(el().size(10.0, 10.0).radius(5.0).fill(if s.online { GREEN } else { RED }))
        .child(label(if s.online { "online" } else { "offline" }))
        .child(label(ms))
        .child(btn("unload".to_string(), "Unload").on_press(|s: &mut State| api::unload(&s.inbox)))
        .child(label(s.audio_err.as_ref().map(|e| format!("audio: {e}")).unwrap_or_default()))
}

/// What an agent just changed, with Undo: nothing it does is hidden or final.
fn agent_bar(s: &State) -> El {
    let Some(c) = &s.agent else { return el().key("agent-none") };
    let t = tok::theme(true);
    let song = s.songs.iter().find(|x| x.id == c.song_id).filter(|x| s.sel.as_ref() != Some(&x.id)).map(|x| format!(" in {}", x.title)).unwrap_or_default();
    let said = if c.undone { format!("Undone: {}{song}", c.what) } else { format!("Your agent changed: {}{song}", c.what) };
    let redo = c.undone;
    row().key("agent-bar").gap(10.0).px(10.0).py(5.0).items_center().fill(tok::accent(0, true).alpha(0.22))
        .child(text(said).font(type_::BODY).color(t.text).truncate().grow(1.0).w(0.0))
        .child(btn("agent-undo".to_string(), if redo { "Redo" } else { "Undo" }).on_press(move |s: &mut State| api::undo_agent(&s.inbox, redo)))
        .child(btn("agent-hide".to_string(), "×").px(8.0).on_press(|s: &mut State| s.agent = None))
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    // Clicking a button must not focus it, or Space would press it again instead of play/pause.
    cx.keyboard_focus_only();
    let t = tok::theme(true);
    col().w_full().h_full().fill(t.bg)
        .child(generate_panel(s))
        .child(row().grow(1.0).min_h(0.0).child(sidebar(s))
            .child(col().grow(1.0).min_w(0.0).min_h(0.0).child(player_bar(s).key("player")).child(agent_bar(s)).child(song_view(s).key("song-view"))))
        .on_drop_files(|s: &mut State, files, _| for f in files {
            log!("file dropped: {}", f.display());
            api::import_path(&s.inbox, f, true)
        })
}
