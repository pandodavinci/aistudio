use crate::{api, State, HEADER_W, LANE_H, LANE_W};
use rune::tok::{self, type_};
use rune::{Color, Cx, Drag, El, FileDialogOptions, LineCap, ScrollSpec, Shape, Tx, canvas, col, el, memo, row, text, text_input};
use studio_core::*;

const PALETTE: [Color; 6] = [
    Color { r: 0.95, g: 0.45, b: 0.45, a: 1.0 }, Color { r: 0.95, g: 0.75, b: 0.35, a: 1.0 },
    Color { r: 0.45, g: 0.85, b: 0.5, a: 1.0 }, Color { r: 0.4, g: 0.7, b: 0.95, a: 1.0 },
    Color { r: 0.75, g: 0.55, b: 0.95, a: 1.0 }, Color { r: 0.7, g: 0.7, b: 0.75, a: 1.0 },
];
const GREEN: Color = Color { r: 0.3, g: 0.85, b: 0.45, a: 1.0 };
const RED: Color = Color { r: 0.95, g: 0.4, b: 0.4, a: 1.0 };

fn btn(key: String, label: &str) -> El {
    let t = tok::theme(true);
    el().key(key).role("button").label(label.to_string()).focusable(true).px(10.0).py(5.0).radius(6.0)
        .fill(t.card).border(1.0, t.card_border).hover(t.hover).press(t.press).center()
        .child(text(label).font(type_::LABEL).color(t.text))
}
fn label(s: impl Into<String>) -> El { text(s.into()).font(type_::LABEL).color(tok::theme(true).text_secondary) }
fn mm(secs: f64) -> String { format!("{}:{:02}", (secs / 60.0) as u32, (secs % 60.0) as u32) }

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
        .child(status_line(s));
    let right = col().w(300.0).gap(6.0)
        .child(row().gap(6.0)
            .child(field(&s.duration, "duration", "secs").w(70.0).on_edit(|s: &mut State| &mut s.duration).single_line())
            .child(field(&s.bpm, "bpm", "bpm").w(70.0).on_edit(|s: &mut State| &mut s.bpm).single_line())
            .child(field(&s.key, "key", "key (A minor)").grow(1.0).on_edit(|s: &mut State| &mut s.key).single_line()))
        .child(picker)
        .child(row().gap(8.0).items_center()
            .child(el().key("then-import").role("switch").label("then import").checked(s.then_import).focusable(true)
                .size(18.0, 18.0).radius(4.0).border(1.0, t.card_border)
                .fill(if s.then_import { tok::accent(0, true) } else { t.card })
                .on_press(|s: &mut State| s.then_import = !s.then_import))
            .child(label("then import to tracks")))
        .child(row().gap(8.0)
            .child({
                let busy = s.sending.is_some() || active_generate(s).is_some();
                let b = btn("generate".to_string(), if busy { "Generating…" } else { "Generate" });
                if s.sending.is_some() { b.opacity(0.5) } else { b.on_press(|s: &mut State| s.generate()) }
            })
            .child(btn("import-file".to_string(), "Import audio file…").on_press(|_: &mut State, tx: &mut Tx| {
                let o = FileDialogOptions { title: "Import audio".into(), ..Default::default() };
                tx.open_files(o, |s: &mut State, r, _| match r {
                    Ok(Some(files)) => for f in files { api::import_path(&s.inbox, &f) },
                    Ok(None) => {}
                    Err(e) => s.notice = format!("dialog: {e}"),
                });
            })));
    row().gap(12.0).padding(10.0).fill(t.card).child(left).child(right)
}

/// The generate job the user is waiting for: the newest queued or running one.
fn active_generate(s: &State) -> Option<&Job> {
    s.jobs.iter().find(|j| matches!(j.spec, JobSpec::Generate(_)) && matches!(j.status, JobStatus::Queued | JobStatus::Running))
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
    } else if let Some(j) = s.jobs.iter().find(|j| matches!(j.spec, JobSpec::Generate(_))) {
        match j.status {
            JobStatus::Done => ("✓ Last generation done: it is at the top of Generations (▶ to play)".to_string(), t.text_secondary),
            JobStatus::Failed => (format!("✗ Last generation failed: {}", j.error.clone().unwrap_or_default()), RED),
            JobStatus::Cancelled => ("Last generation was cancelled".to_string(), t.text_secondary),
            _ => (String::new(), t.text_secondary),
        }
    } else {
        ("Ready. Describe the music, then Generate.".to_string(), t.text_secondary)
    };
    text(msg).key("status-line").font(type_::LABEL).color(color).truncate()
}

fn sidebar(s: &State) -> El {
    let t = tok::theme(true);
    let head = |k: &str| text(k.to_string()).font(type_::TITLE).color(t.text);
    let mut gens = col().gap(4.0);
    if s.generations.is_empty() { gens = gens.child(label("none yet")); }
    for g in &s.generations {
        let sel = s.sel_gen.as_deref() == Some(&g.id);
        let (id, id2, g2) = (g.id.clone(), g.id.clone(), g.clone());
        gens = gens.child(col().key(format!("gen/{}", g.id)).gap(4.0).padding(6.0).radius(6.0)
            .fill(if sel { t.hover } else { t.card })
            .on_press(move |s: &mut State| s.sel_gen = Some(id.clone()))
            .child(text(format!("{}  ·  {}", g.title, mm(g.duration_secs))).font(type_::LABEL).color(t.text).truncate())
            .child(row().gap(6.0)
                .child(btn(format!("play/{}", g.id), "▶").on_press(move |s: &mut State| s.preview(&g2)))
                .child(btn(format!("imp/{}", g.id), "Import to tracks")
                    .on_press(move |s: &mut State| api::import_generation(&s.inbox, &id2)))));
    }
    let mut projs = col().gap(4.0);
    if s.projects.is_empty() { projs = projs.child(label("none yet")); }
    for p in &s.projects {
        let open = s.project.as_ref().is_some_and(|x| x.id == p.id);
        let p2 = p.clone();
        projs = projs.child(row().key(format!("proj/{}", p.id)).padding(6.0).radius(6.0)
            .fill(if open { t.hover } else { t.card })
            .on_press(move |s: &mut State| s.open_project(p2.clone()))
            .child(text(format!("{}  ·  {}", p.title, mm(p.duration_secs))).font(type_::LABEL).color(t.text).truncate()));
    }
    let mut jobs = col().gap(4.0);
    let shown: Vec<&Job> = s.jobs.iter().filter(|j| matches!(j.status, JobStatus::Queued | JobStatus::Running | JobStatus::Failed)).take(8).collect();
    if shown.is_empty() { jobs = jobs.child(label("idle")); }
    for j in shown {
        let kind = match &j.spec { JobSpec::Generate(g) => format!("generate: {}", g.caption), JobSpec::Import(_) => "import".into() };
        let mut c = col().key(format!("job/{}", j.id)).gap(3.0).padding(6.0).radius(6.0).fill(t.card)
            .child(text(kind).font(type_::LABEL).color(t.text).truncate());
        match j.status {
            JobStatus::Failed => c = c.child(text(format!("failed: {}", j.error.clone().unwrap_or_default())).font(type_::LABEL).color(RED).wrap()),
            JobStatus::Queued => c = c.child(label("queued")),
            _ => c = c.child(label(j.stage.clone())).child(bar(j.progress.unwrap_or(0.0), 250.0, GREEN)),
        }
        jobs = jobs.child(c);
    }
    col().w(300.0).h_full().min_h(0.0).padding(10.0).gap(8.0).fill(t.bg)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(head("Generations")).child(gens)
        .child(head("Projects")).child(projs)
        .child(head("Jobs")).child(jobs)
}

fn lane_view(s: &State, i: usize, pid: &str) -> El {
    let t = tok::theme(true);
    let l = &s.lanes[i];
    let color = PALETTE[i % PALETTE.len()];
    let tog = |key: String, lab: &str, on: bool, c: Color| {
        let mut b = btn(key, lab).px(8.0);
        if on { b = b.fill(c); }
        b
    };
    let header = col().w(HEADER_W).gap(4.0).padding(6.0).fill(t.card)
        .child(text(l.name.clone()).font(type_::LABEL).color(color))
        .child(row().gap(4.0)
            .child(tog(format!("m/{i}"), "M", l.mute, RED).on_press(move |s: &mut State| { s.lanes[i].mute = !s.lanes[i].mute; s.apply_gains(); }))
            .child(tog(format!("s/{i}"), "S", l.solo, GREEN).on_press(move |s: &mut State| { s.lanes[i].solo = !s.lanes[i].solo; s.apply_gains(); })))
        .child(slider(format!("vol/{i}"), l.vol / 1.5, move |s, v| { s.lanes[i].vol = v * 1.5; s.apply_gains(); }));
    let wave = match &l.loaded {
        Some(ld) => {
            let peaks = ld.peaks.clone();
            memo(format!("wf/{pid}/{}", l.name), (), move || {
                let mid = LANE_H / 2.0;
                let n = peaks.len();
                let mut env: Vec<[f32; 2]> = Vec::with_capacity(2 * n);
                for (x, p) in peaks.iter().enumerate() { env.push([x as f32 * LANE_W / n as f32, mid - p.1 * (mid - 1.0)]); }
                for (x, p) in peaks.iter().enumerate().rev() { env.push([x as f32 * LANE_W / n as f32, mid - p.0 * (mid - 1.0)]); }
                canvas(Shape::new().fill(env, color).line([0.0, mid], [LANE_W, mid], 0.5, LineCap::Butt, color.alpha(0.5))
                    .view_box(LANE_W, LANE_H)).size(LANE_W, LANE_H)
            })
        }
        None => el().size(LANE_W, LANE_H).center().child(label("loading…")),
    };
    row().key(format!("lane/{i}")).gap(4.0).h(LANE_H + 12.0).child(header)
        .child(el().key(format!("wf/{i}")).w(LANE_W).h(LANE_H + 12.0).fill(t.bg).items_center().justify_center().child(wave)
            .on_drag(move |s: &mut State, d: &mut Drag, _: &mut Tx| s.seek((d.x / d.w.max(1.0)).clamp(0.0, 1.0))))
}

fn track_view(s: &State) -> El {
    let t = tok::theme(true);
    let Some(p) = &s.project else {
        return col().grow(1.0).center().child(label("Open a project (or import an audio file / drop one on the window)"));
    };
    let transport = row().gap(8.0).items_center()
        .child(btn("play".to_string(), if s.playing { "Pause" } else { "Play" }).on_press(|s: &mut State| s.toggle_play()))
        .child(btn("stop".to_string(), "Stop").on_press(|s: &mut State| s.stop()))
        .child(text("00:00 / 00:00").key("clock").w(120.0).font(type_::BODY).color(t.text).live_text(&s.live_time))
        .child(label(format!("{} · {}", p.title, p.origin)));
    let mut lanes = col().gap(6.0);
    for i in 0..s.lanes.len() { lanes = lanes.child(lane_view(s, i, &p.id)); }
    let lanes = col().gap(0.0).child(lanes)
        .child(el().key("playhead").pin(Some(0.0), Some(0.0), None, Some(0.0)).w(2.0).fill(Color { r: 1.0, g: 1.0, b: 1.0, a: 0.9 })
            .live_offset(&s.live_playhead));
    col().grow(1.0).gap(10.0).padding(10.0).child(transport).child(lanes)
}

fn status_bar(s: &State) -> El {
    let t = tok::theme(true);
    let ms = match s.model_state { Some(ModelState::Ready) => "model: loaded in GPU", Some(ModelState::Loading) => "model: loading…",
        Some(ModelState::Unloaded) => "model: unloaded", None => "model: ?" };
    row().gap(14.0).px(10.0).py(6.0).items_center().fill(t.card)
        .child(el().size(10.0, 10.0).radius(5.0).fill(if s.online { GREEN } else { RED }))
        .child(label(if s.online { "server online" } else { "server offline" }))
        .child(label(ms))
        .child(btn("unload".to_string(), "Unload model").on_press(|s: &mut State| api::unload(&s.inbox)))
        .child(label(s.audio_err.as_ref().map(|e| format!("audio: {e}")).unwrap_or_default()))
        .child(text(s.notice.clone()).font(type_::LABEL).color(t.text_secondary).grow(1.0).truncate())
}

pub fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    col().w_full().h_full().fill(t.bg)
        .child(generate_panel(s))
        .child(row().grow(1.0).min_h(0.0).child(sidebar(s)).child(track_view(s)))
        .child(status_bar(s))
        .on_drop_files(|s: &mut State, files, _| for f in files { api::import_path(&s.inbox, f) })
}
