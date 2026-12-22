//! The sections of a song, a new order of them, and the song as layers for a game.
use crate::view::{btn, chip, label, small};
use crate::{api, State, HEADER_W};
use rune::tok::{self, type_};
use rune::{Color, El, col, el, row, text};
use studio_core::*;

const NAMES: [&str; 8] = ["Intro", "Verse", "Chorus", "Bridge", "Break", "Build", "Drop", "Outro"];

fn color(kind: &str) -> Color {
    let c = |r: f32, g: f32, b: f32| Color { r, g, b, a: 1.0 };
    match kind {
        "Intro" | "Outro" => c(0.45, 0.55, 0.65),
        "Verse" => c(0.35, 0.6, 0.85),
        "Chorus" | "Drop" => c(0.9, 0.55, 0.3),
        "Bridge" | "Build" => c(0.65, 0.45, 0.85),
        "Break" => c(0.35, 0.65, 0.5),
        // Part A, B, C…
        other => match other.bytes().last().unwrap_or(0) % 4 { 0 => c(0.4, 0.65, 0.6), 1 => c(0.35, 0.6, 0.85), 2 => c(0.9, 0.55, 0.3), _ => c(0.65, 0.45, 0.85) },
    }
}

impl State {
    fn section_secs(&self, i: usize) -> Option<(f64, f64)> {
        let song = self.song()?;
        let (s, g) = (song.sections.get(i)?, song.grid());
        let at = |bar: i64| g.secs(bar as f64 * g.per_bar as f64).clamp(0.0, song.duration_secs);
        Some((at(s.bar), at(s.bar + s.bars)))
    }

    /// Selected: its bars repeat. While arranging: it goes at the end of the new order.
    fn click_section(&mut self, i: usize) {
        if let Some(order) = &mut self.arrange {
            order.push(i);
            self.arrange_at = order.len() - 1;
            return;
        }
        if self.section == Some(i) {
            self.section = None;
            self.set_loop(None);
            return;
        }
        self.section = Some(i);
        if let Some(range) = self.section_secs(i) { self.set_loop(Some(range)); }
    }

    fn edit_sections(&mut self, f: impl FnOnce(&mut Vec<Section>, usize)) {
        let (Some(id), Some(i)) = (self.sel.clone(), self.section) else { return };
        let Some(song) = self.songs.iter_mut().find(|s| s.id == id) else { return };
        if i >= song.sections.len() { return; }
        f(&mut song.sections, i);
        Section::number(&mut song.sections);
        song.sections_by_hand = true;
        let sections = Some(song.sections.clone());
        if !self.mock { api::edit_song(&self.inbox, &id, SongEdit { sections, ..Default::default() }, "changing the sections"); }
        if let Some(range) = self.section_secs(i) { self.set_loop(Some(range)); }
    }

    /// Divide the selected section at the playhead, on the nearest bar line.
    fn split_section(&mut self) {
        let at = self.audio.as_ref().map_or(0.0, |a| a.sh.pos_secs());
        let Some(bar) = self.song().map(|s| { let g = s.grid(); (g.at(at) / g.per_bar as f64).round() as i64 }) else { return };
        self.edit_sections(|all, i| {
            let (start, end) = (all[i].bar, all[i].bar + all[i].bars);
            // The playhead is somewhere else: in the middle then.
            let cut = if (start + 1..end).contains(&bar) { bar } else { start + (end - start) / 2 };
            if cut <= start { return; }
            all[i].bars = cut - start;
            all.insert(i + 1, Section { name: all[i].name.clone(), bar: cut, bars: end - cut });
        });
    }

    fn start_arranging(&mut self) {
        self.arrange = self.song().map(|s| (0..s.sections.len()).collect());
        self.arrange_at = 0;
        self.section = None;
        self.set_loop(None);
    }

    fn make_arrangement(&mut self) {
        let (Some(order), Some(song)) = (self.arrange.take(), self.song()) else { return };
        let parts = order.iter().filter_map(|i| song.sections.get(*i).cloned()).collect();
        log!("arrange {}: {order:?}", song.id);
        api::arrange(&self.inbox, &song.id, ArrangeRequest { parts, title: None });
        self.notice = "putting the new version together…".into();
    }

    pub fn open_game(&mut self) {
        self.game_open = true;
        self.sync_lanes();
    }

    pub fn set_game_level(&mut self, level: Option<u8>) {
        self.game_level = level;
        if level.is_some() && self.original { self.set_original(false); }
        self.apply_gains();
    }

    fn close_game(&mut self) {
        self.game_open = false;
        self.set_game_level(None);
        self.sync_lanes();
    }

    fn set_game_layer(&mut self, track: &str, level: u8) {
        let Some(id) = self.sel.clone() else { return };
        let Some(song) = self.songs.iter_mut().find(|s| s.id == id) else { return };
        let mut game = song.game_mix();
        game.levels.insert(track.to_string(), level);
        song.game = Some(game.clone());
        if !self.mock { api::edit_song(&self.inbox, &id, SongEdit { game: Some(game), ..Default::default() }, "changing the game layers"); }
        self.apply_gains();
    }

    fn export_game(&mut self) {
        let Some(song) = self.song() else { return };
        if self.export_busy { return; }
        let range = self.loop_range.unwrap_or_else(|| {
            // Everything, from the first bar line to the last.
            let g = song.grid();
            let bars = (g.at(song.duration_secs) / g.per_bar as f64).floor();
            (g.first, g.secs(bars * g.per_bar as f64))
        });
        let req = GameExport { dest_dir: std::path::PathBuf::from(crate::expand_home(self.export_dir.text.trim())), range: [range.0, range.1], format: ExportFormat::Ogg, name: None };
        log!("game layers of {}: {:.2}-{:.2} s", song.id, range.0, range.1);
        api::export_game(&self.inbox, &song.id, req);
        self.export_busy = true;
        self.export_msg = None;
    }
}

/// The sections above the ruler, as wide as they last.
pub fn strip(s: &State, song: &Song) -> El {
    let t = tok::theme(true);
    let head = row().w(HEADER_W).gap(4.0).px(6.0).items_center()
        .child(small("arrange".into(), "Arrange…").on_press(|s: &mut State| s.start_arranging()))
        .child(small("game".into(), "Game layers").on_press(|s: &mut State| if s.game_open { s.close_game() } else { s.open_game() }));
    let mut line = row().grow(1.0).w(0.0).h(20.0);
    if song.sections.is_empty() {
        line = line.child(label("no sections found: loop a part and export it, or let your agent name them"));
    } else {
        let g = song.grid();
        let len = song.duration_secs.max(0.001);
        let at = |bar: i64| (g.secs(bar as f64 * g.per_bar as f64) / len).clamp(0.0, 1.0) as f32;
        let mut done = 0.0;
        for (i, sec) in song.sections.iter().enumerate() {
            let (a, b) = (at(sec.bar), at(sec.bar + sec.bars));
            if a > done { line = line.child(el().grow(a - done).w(0.0)); }
            let on = s.section == Some(i);
            let c = color(sec.kind());
            line = line.child(row().key(format!("section/{i}")).grow((b - a).max(0.001)).w(0.0).h(20.0).px(4.0).radius(3.0).items_center()
                .fill(c.alpha(if on { 0.95 } else { 0.45 })).border(1.0, t.bg).cursor(rune::Cursor::Pointer)
                .child(text(sec.name.clone()).font(type_::LABEL).color(t.text).truncate())
                .on_press(move |s: &mut State| s.click_section(i)));
            done = b;
        }
        if done < 0.999 { line = line.child(el().grow(1.0 - done).w(0.0)); }
    }
    let mut out = col().key("sections").gap(4.0).child(row().key("section-line").gap(4.0).h(20.0).child(head).child(line));
    if let Some(sec) = s.section.and_then(|i| song.sections.get(i)) {
        let mut tools = row().gap(5.0).items_center().child(label(format!("{} · {} bars", sec.name, sec.bars)).w(HEADER_W));
        for name in NAMES {
            tools = tools.child(chip(format!("section-name/{name}"), name, sec.kind() == name).px(6.0).py(1.0)
                .on_press(move |s: &mut State| s.edit_sections(|all, i| all[i].name = name.to_string())));
        }
        out = out.child(tools.key("section-tools")
            .child(small("section-split".into(), "Split at playhead").on_press(|s: &mut State| s.split_section()))
            .child(small("section-join".into(), "Join with next").on_press(|s: &mut State| s.edit_sections(|all, i| if i + 1 < all.len() {
                let next = all.remove(i + 1);
                all[i].bars += next.bars;
            }))));
    }
    if let Some(order) = &s.arrange { out = out.child(arranging(s, song, order)); }
    if s.game_open { out = out.child(game(s, song)); }
    out
}

fn arranging(s: &State, song: &Song, order: &[usize]) -> El {
    let t = tok::theme(true);
    let mut line = row().gap(4.0).items_center().flex_wrap();
    for (n, i) in order.iter().enumerate() {
        let Some(sec) = song.sections.get(*i) else { continue };
        let on = n == s.arrange_at;
        line = line.child(btn(format!("arr/{n}"), &sec.name).px(8.0).fill(color(sec.kind()).alpha(if on { 0.95 } else { 0.4 }))
            .on_press(move |s: &mut State| s.arrange_at = n));
    }
    let act = |key: &str, name: &str, f: fn(&mut Vec<usize>, &mut usize)| {
        small(key.into(), name).on_press(move |s: &mut State| {
            if let Some(o) = &mut s.arrange { if s.arrange_at < o.len() { f(o, &mut s.arrange_at); } s.arrange_at = s.arrange_at.min(o.len().saturating_sub(1)); }
        })
    };
    let bars: i64 = order.iter().filter_map(|i| song.sections.get(*i)).map(|s| s.bars).sum();
    let g = song.grid();
    col().key("arrange-panel").gap(8.0).padding(10.0).radius(6.0).fill(t.card).border(1.0, tok::accent(0, true).alpha(0.6))
        .child(label("The new order. Click a section above to add it at the end; the song itself is kept."))
        .child(line)
        .child(row().gap(6.0).items_center()
            .child(act("arr-left", "◀ earlier", |o, i| if *i > 0 { o.swap(*i, *i - 1); *i -= 1; }))
            .child(act("arr-right", "later ▶", |o, i| if *i + 1 < o.len() { o.swap(*i, *i + 1); *i += 1; }))
            .child(act("arr-twice", "Repeat", |o, i| { o.insert(*i + 1, o[*i]); *i += 1; }))
            .child(act("arr-remove", "Remove", |o, i| { o.remove(*i); }))
            .child(el().grow(1.0))
            .child(label(format!("{bars} bars, {}", crate::mm(bars as f64 * g.per_bar as f64 * 60.0 / g.bpm))))
            .child(btn("arr-make".into(), "Make new version").fill(tok::accent(0, true)).on_press(|s: &mut State| s.make_arrangement()))
            .child(btn("arr-close".into(), "Cancel").on_press(|s: &mut State| s.arrange = None)))
}

fn game(s: &State, song: &Song) -> El {
    let t = tok::theme(true);
    let g = song.game_mix();
    let mut hear = row().gap(6.0).items_center().child(label("Hear it as").w(80.0));
    for (i, name) in g.names.iter().enumerate() {
        let level = i as u8 + 1;
        hear = hear.child(chip(format!("game-hear/{level}"), name, s.game_level == Some(level)).on_press(move |s: &mut State| s.set_game_level(Some(level))));
    }
    hear = hear.child(chip("game-hear/all".into(), "the song", s.game_level.is_none()).on_press(|s: &mut State| s.set_game_level(None)));
    let mut tracks = row().gap(14.0).flex_wrap();
    for l in song.layers() {
        let now = *g.levels.get(&l.name).unwrap_or(&0);
        let mut choice = row().gap(3.0).items_center().child(label(l.name.clone()).px(2.0));
        for level in 0..=g.names.len() as u8 {
            let (track, lab) = (l.name.clone(), if level == 0 { "–".to_string() } else { level.to_string() });
            choice = choice.child(chip(format!("game-l/{}/{level}", l.name), &lab, now == level).px(6.0).py(1.0).on_press(move |s: &mut State| s.set_game_layer(&track, level)));
        }
        tracks = tracks.child(choice);
    }
    let what = match s.loop_range { Some((a, b)) => format!("the loop, {:.1} s", b - a), None => "the whole song (select a section to use only that)".into() };
    let mut last = row().gap(8.0).items_center()
        .child(btn("game-export".into(), if s.export_busy { "Exporting…" } else { "Export for the game" }).fill(tok::accent(0, true)).on_press(|s: &mut State| s.export_game()))
        .child(label(format!("{what} → {}", s.export_dir.text)));
    if let Some(Ok((n, dir))) = &s.export_msg {
        let d = dir.clone();
        last = last.child(text(format!("✓ {n} files")).font(type_::LABEL).color(Color { r: 0.3, g: 0.85, b: 0.45, a: 1.0 }))
            .child(small("game-folder".into(), "Open folder").on_press(move |_: &mut State| api::open_folder(&d)));
    }
    if !s.export_note.is_empty() && s.export_msg.is_some() { last = last.child(text(s.export_note.clone()).font(type_::LABEL).color(Color { r: 0.95, g: 0.7, b: 0.3, a: 1.0 })); }
    if let Some(Err(e)) = &s.export_msg { last = last.child(text(e.clone()).font(type_::LABEL).color(Color { r: 0.95, g: 0.4, b: 0.4, a: 1.0 })); }
    col().key("game-panel").gap(8.0).padding(10.0).radius(6.0).fill(t.card).border(1.0, tok::accent(0, true).alpha(0.6))
        .child(row().items_center().child(label("Music that follows the game: every level adds tracks to the ones before. One looping file per level, always in time.").grow(1.0))
            .child(btn("game-close".into(), "Done").on_press(|s: &mut State| s.close_game())))
        .child(hear).child(tracks).child(last)
}
