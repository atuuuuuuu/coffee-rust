//! The Video tab: media, timeline, inspector, playback and export.
use super::timeline::{Media as Strip, PEAKS, Timeline, clock};
use super::*;
use crate::compose::Compositor;
use crate::grade::{Adj, LOOKS};
use crate::model::*;
use crate::{export, media};
use egui::{ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};

struct Job { p: Arc<Project>, t: f64, w: usize, h: usize }
enum Msg { Frame(media::Frame), Imported(Result<Media, String>, bool), Thumbs(String, Vec<media::Frame>), Peaks(String, Vec<f32>), Exported(Result<PathBuf, String>), Tool(String, Result<Media, String>) }
#[derive(Clone, Copy, PartialEq)]
enum Panel { Media, Text, Transitions, Looks, Effects }
struct Running { progress: Arc<AtomicU32>, cancel: Arc<AtomicBool> }

pub struct VideoTab {
    p: Project, hist: History<Project>, sel: Vec<String>, now: f64, playing: Option<sound::Player>, line: Timeline, panel: Panel,
    path: Option<PathBuf>, dirty: bool, autosave_at: f64, recovered: Option<Project>,
    strips: HashMap<String, Strip>, pending: usize, frame: Option<TextureHandle>, asked: Option<(Arc<Project>, u64, usize, usize)>, arc: Arc<Project>,
    export: Option<export::Opts>, running: Option<Running>, last_export: Option<PathBuf>, clip_drag: Option<(f64, f64)>,
    programs: Vec<crate::tools::Tool>, new_program: crate::tools::Tool,
    jobs: Latest<Job>, tx: Sender<Msg>, rx: Receiver<Msg>, ctx: egui::Context, pub asks: Vec<Ask>,
}
fn tex(ctx: &egui::Context, name: &str, f: &media::Frame) -> TextureHandle { ctx.load_texture(name, ColorImage::from_rgba_unmultiplied([f.w, f.h], f.px.as_flattened()), TextureOptions::LINEAR) }

impl VideoTab {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let jobs: Latest<Job> = Default::default();
        let (j, t, c) = (jobs.clone(), tx.clone(), ctx.clone());
        std::thread::spawn(move || { let mut k = Compositor::new(); while let Some(q) = j.take() { if t.send(Msg::Frame(k.frame(&q.p, q.t, q.w, q.h))).is_err() { break; } c.request_repaint(); } });
        let p = Project::default();
        let recovered = std::fs::read_to_string(crate::store::recovery()).ok().and_then(|s| Project::from_json(&s).ok()).filter(|p| !p.clips.is_empty());
        VideoTab { hist: History::new(&p), arc: Arc::new(p.clone()), p, sel: vec![], now: 0.0, playing: None, line: Default::default(), panel: Panel::Media, path: None, dirty: false, autosave_at: 0.0, recovered, strips: Default::default(), pending: 0, frame: None, asked: None, export: None, running: None, last_export: None, clip_drag: None, programs: crate::tools::load(), new_program: crate::tools::Tool { name: String::new(), command: String::new() }, jobs, tx, rx, ctx: ctx.clone(), asks: vec![] }
    }
    pub fn project(&self) -> &Project { &self.p }
    pub fn seek(&mut self, t: f64) { self.pause(); self.now = t.clamp(0.0, self.p.duration()); }
    pub fn select(&mut self, id: &str) { self.sel = vec![id.into()]; }
    pub fn edit(&mut self, f: impl FnOnce(&mut Project)) { f(&mut self.p); }
    pub fn busy(&self) -> bool { self.pending > 0 || self.frame.is_none() }
    pub fn pause(&mut self) { self.playing = None; }
    fn toast(&mut self, s: impl Into<String>) { self.asks.push(Ask::Toast(s.into())); }
    /// Project files open; anything else is imported and placed on the timeline.
    pub fn open(&mut self, paths: Vec<PathBuf>) {
        for f in paths {
            match ext(&f).as_str() {
                "brew" | "vproj" => match std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|s| Project::from_json(&s)) { Ok(p) => { self.replace(p); self.path = Some(f); } Err(e) => self.toast(e) },
                "srt" | "vtt" => self.captions(&f),
                _ => self.import(f, true),
            }
        }
    }
    fn replace(&mut self, p: Project) {
        self.pause(); self.p = p; self.hist = History::new(&self.p); self.sel.clear(); self.now = 0.0; self.path = None; self.dirty = false; self.strips.clear(); self.line.refit();
        for m in self.p.media.clone() { self.strip(&m); }
        let gone = self.p.media.iter().filter(|m| !std::path::Path::new(&m.path).exists()).map(|m| m.name.clone()).collect::<Vec<_>>();
        if !gone.is_empty() { self.toast(format!("Missing files: {}", gone.join(", "))); }
        let _ = std::fs::remove_file(crate::store::recovery());
    }
    fn import(&mut self, f: PathBuf, place: bool) {
        self.pending += 1;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || { let _ = tx.send(Msg::Imported(media::probe(&f), place)); ctx.request_repaint(); });
    }
    fn strip(&mut self, m: &Media) {
        self.pending += 1;
        let (tx, ctx, m) = (self.tx.clone(), self.ctx.clone(), m.clone());
        std::thread::spawn(move || {
            let f = PathBuf::from(&m.path);
            let n = if m.kind == "audio" { 0 } else if m.kind == "image" { 1 } else { (m.dur as usize).clamp(4, 40) };
            let _ = tx.send(Msg::Thumbs(m.id.clone(), if n > 0 { media::thumbs(&f, m.dur, n, 54) } else { vec![] }));
            ctx.request_repaint();
            if m.has_audio { if let Ok(a) = media::Pcm::open(&f, 1.0, 0.0, 0.0) { let _ = tx.send(Msg::Peaks(m.id, media::peaks(&a, PEAKS as u32))); ctx.request_repaint(); } }
        });
    }
    fn place(&mut self, m: &Media) {
        let kind = match m.kind.as_str() { "audio" => Kind::Audio, "image" => Kind::Image, _ => Kind::Video };
        let dur = self.p.q(if m.dur > 0.0 { m.dur } else { 4.0 }).max(self.p.frame());
        let mut c = Clip { kind, media: Some(m.id.clone()), dur, ..Default::default() };
        if kind == Kind::Audio {
            c.start = self.p.q(self.now);
            let free = self.p.tracks.iter().find(|t| t.kind == "a" && self.p.free_at(&t.id, c.start, dur, "")).map(|t| t.id.clone());
            c.track = free.unwrap_or_else(|| self.p.add_track("a", false));
        } else { let Some(t) = self.p.main_track() else { return }; c.start = self.p.on_track(&t).last().map_or(0.0, |&i| self.p.clips[i].end()); c.track = t; }
        self.sel = vec![c.id.clone()];
        self.p.clips.push(c);
        self.line.refit();
    }
    fn add_text(&mut self, t: Text, dur: f64, at: f64) {
        let track = self.p.tracks.iter().find(|k| k.text && self.p.free_at(&k.id, at, dur, "")).map(|k| k.id.clone()).unwrap_or_else(|| self.p.add_track("v", true));
        let c = Clip { kind: Kind::Text, track, start: self.p.q(at), dur: self.p.q(dur).max(self.p.frame()), text: Some(t), ..Default::default() };
        self.sel = vec![c.id.clone()];
        self.p.clips.push(c);
    }
    fn add_shape(&mut self, kind: &str) {
        let (at, dur) = (self.p.q(self.now), 4.0);
        let main = self.p.main_track();
        let track = self.p.tracks.iter().find(|t| t.kind == "v" && Some(&t.id) != main.as_ref() && self.p.free_at(&t.id, at, dur, "")).map(|t| t.id.clone()).unwrap_or_else(|| self.p.add_track("v", false));
        let c = Clip { kind: Kind::Shape, track, start: at, dur, name: Some(tr(layers_ui::shape_name(kind)).into()), shape: Some(Shape { kind: kind.into(), w: 40.0, h: 40.0, color: "#e0b25a".into() }), ..Default::default() };
        self.sel = vec![c.id.clone()];
        self.p.clips.push(c);
    }
    /// Run a filter program on a clip's file and swap in the result.
    fn run_program(&mut self, id: &str, t: crate::tools::Tool) {
        let Some(m) = self.p.clip(id).and_then(|c| self.p.media_of(c)).cloned() else { return };
        self.pending += 1;
        let (id, tx, ctx) = (id.to_string(), self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let d = crate::store::dir().join("layers"); let _ = std::fs::create_dir_all(&d);
            let i = PathBuf::from(&m.path); let o = d.join(format!("{}.{}", uid(), if m.kind == "image" { "png".into() } else { ext(&i) }));
            let _ = tx.send(Msg::Tool(id, crate::tools::run(&t, &i, &o).and_then(|f| media::probe(&f)))); ctx.request_repaint();
        });
    }
    fn captions(&mut self, f: &std::path::Path) {
        let l = std::fs::read_to_string(f).map(|s| parse_srt(&s)).unwrap_or_default();
        if l.is_empty() { return self.toast("No captions found in that file"); }
        let n = l.len();
        for (a, z, s) in l { self.add_text(Text { s, size: 5.5, boxed: true, ..Default::default() }, z - a, a); if let Some(c) = self.p.clips.last_mut() { c.p.insert("y".into(), 38.0); } }
        self.toast(format!("{n} captions added"));
    }
    pub fn set_grade(&mut self, g: Adj) -> bool { let Some(id) = self.sel.first().cloned() else { return false }; let Some(c) = self.p.clip_mut(&id).filter(|c| c.kind != Kind::Audio && c.kind != Kind::Text) else { return false }; c.grade = Some(g); true }

    fn receive(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Frame(f) => match &mut self.frame { Some(t) if t.resolution() == [f.w, f.h] => t.set(ColorImage::from_rgba_unmultiplied([f.w, f.h], f.px.as_flattened()), TextureOptions::LINEAR), t => *t = Some(tex(&self.ctx, "frame", &f)) },
                Msg::Imported(r, place) => { self.pending -= 1; match r {
                    Ok(m) => { let m = match self.p.media.iter().find(|o| o.path == m.path) { Some(o) => o.clone(), None => { if self.p.clips.is_empty() && m.kind == "video" && m.h > m.w { (self.p.w, self.p.h) = (1080, 1920); } self.p.media.push(m.clone()); self.strip(&m); m } }; if place { self.place(&m); } }
                    Err(e) => self.toast(e),
                } }
                Msg::Thumbs(id, l) => { self.pending = self.pending.saturating_sub(1); let l = l.iter().map(|f| tex(&self.ctx, "th", f)).collect(); self.strips.entry(id).or_insert(Strip { thumbs: vec![], peaks: vec![] }).thumbs = l; }
                Msg::Peaks(id, l) => self.strips.entry(id).or_insert(Strip { thumbs: vec![], peaks: vec![] }).peaks = l,
                Msg::Tool(clip, r) => { self.pending = self.pending.saturating_sub(1); match r { Ok(m) => { let id = m.id.clone(); self.strip(&m); self.p.media.push(m); if let Some(c) = self.p.clip_mut(&clip) { c.media = Some(id); } } Err(e) => self.toast(e) } }
                Msg::Exported(r) => { self.running = None; self.export = None; match r { Ok(f) => { self.toast(tr("Export finished")); self.last_export = Some(f); } Err(e) => self.toast(e) } }
            }
        }
    }
    fn save(&mut self, again: bool) {
        let to = self.path.clone().filter(|_| !again).or_else(|| rfd::FileDialog::new().add_filter("Coffee project", &["brew"]).set_file_name(format!("{}.brew", self.p.name)).save_file());
        let Some(to) = to else { return };
        self.p.name = to.file_stem().unwrap_or_default().to_string_lossy().into();
        match crate::store::write(&to, self.p.to_json().as_bytes()) { Ok(()) => { self.path = Some(to); self.dirty = false; let _ = std::fs::remove_file(crate::store::recovery()); self.toast(tr("Saved")); } Err(e) => self.toast(e) }
    }
    fn pick(&mut self) { if let Some(f) = rfd::FileDialog::new().pick_files() { self.open(f); } }
    pub fn on_exit(&mut self) { self.pause(); if let Some(r) = &self.running { r.cancel.store(true, Relaxed); } if self.dirty && !self.p.clips.is_empty() { let _ = crate::store::write(&crate::store::recovery(), self.p.to_json().as_bytes()); } }

    pub fn toolbar(&mut self, ui: &mut Ui) {
        if ui.button(tr("New")).clicked() { if self.dirty && !self.p.clips.is_empty() { self.save(false); } if !self.dirty || self.p.clips.is_empty() { self.replace(Project::default()); } }
        if ui.button(tr("Open")).clicked() { self.pick(); }
        if ui.button(tr("Save")).clicked() { self.save(false); }
        let (u, r) = self.hist.can();
        if ui.add_enabled(u, egui::Button::new(tr("Undo"))).clicked() { self.hist.undo(&mut self.p); }
        if ui.add_enabled(r, egui::Button::new(tr("Redo"))).clicked() { self.hist.redo(&mut self.p); }
        ui.label(RichText::new(format!("{}{}", tr(&self.p.name), if self.dirty { " *" } else { "" })).color(DIM));
    }
    pub fn toolbar_right(&mut self, ui: &mut Ui) {
        if ui.add(egui::Button::new(RichText::new(tr("Export")).color(BG).font(semi(13.0))).fill(TEXT)).clicked() { self.ask_export(); }
        let cur = ASPECTS.iter().find(|a| (a.1, a.2) == (self.p.w, self.p.h)).map_or(format!("{} x {}", self.p.w, self.p.h), |a| a.0.into());
        ui.menu_button(cur, |ui| for a in ASPECTS { if ui.button(format!("{}   {} x {}", a.0, a.1, a.2)).clicked() { (self.p.w, self.p.h) = (a.1, a.2); ui.close(); } });
        if !self.p.clips.is_empty() && ui.button(tr("Edit frame in Photo")).clicked() {
            let f = Compositor::new().frame(&self.p, self.now, self.p.w as usize, self.p.h as usize);
            let d = crate::store::dir().join("stills"); let _ = std::fs::create_dir_all(&d); let to = d.join(format!("frame-{}.png", uid()));
            let ok = image::RgbaImage::from_raw(f.w as u32, f.h as u32, f.px.as_flattened().to_vec()).is_some_and(|i| i.save(&to).is_ok());
            if ok { self.asks.push(Ask::OpenPhoto(to)); }
        }
    }
    fn ask_export(&mut self) { if self.p.clips.is_empty() { return self.toast(tr("There is nothing to export yet")); } self.pause(); self.export = Some(export::Opts { path: PathBuf::new(), w: self.p.w as usize, h: self.p.h as usize, fps: self.p.fps, quality: 75, hevc: false }); }

    fn play_pause(&mut self) {
        if self.playing.is_some() { self.pause(); return; }
        if self.p.clips.is_empty() { return; }
        if self.now >= self.p.duration() - self.p.frame() { self.now = 0.0; }
        self.playing = Some(sound::Player::start(self.arc.clone(), self.now));
    }
    fn split(&mut self) { let t = self.now; let ids: Vec<String> = self.p.clips.iter().filter(|c| (self.sel.is_empty() || self.sel.contains(&c.id)) && t > c.start && t < c.end()).map(|c| c.id.clone()).collect(); if let Some(n) = ids.iter().filter_map(|i| self.p.split(i, t)).next_back() { self.sel = vec![n]; } }
    fn trim(&mut self, left: bool) { let t = self.now; let id = self.sel.first().cloned().or_else(|| { let m = self.p.main_track()?; self.p.clips.iter().find(|c| c.track == m && t > c.start && t < c.end()).map(|c| c.id.clone()) }); if let Some(id) = id { let s = self.p.clip(&id).map_or(0.0, |c| c.start); if self.p.clip(&id).is_some_and(|c| t > c.start && t < c.end()) { self.p.trim(&id, left, t); if left && self.p.clip(&id).is_some_and(|c| (c.start - s).abs() < EPS) { self.now = s; } } } }
    fn duplicate(&mut self) { for id in std::mem::take(&mut self.sel) { let Some(mut c) = self.p.clip(&id).cloned() else { continue }; c.id = uid(); c.start = c.end(); if self.p.main_track().as_deref() == Some(&c.track) { c.start -= c.dur * 0.4; let n = c.id.clone(); self.p.clips.push(c); self.p.arrange(&n); self.sel.push(n); continue; } if !self.p.free_at(&c.track, c.start, c.dur, "") { c.track = self.p.add_track(if c.kind == Kind::Audio { "a" } else { "v" }, c.kind == Kind::Text); } self.sel.push(c.id.clone()); self.p.clips.push(c); } }
    fn delete(&mut self, ripple: bool) { let ids = std::mem::take(&mut self.sel); self.p.remove(&ids, ripple); }
    fn keys(&mut self, ui: &Ui) {
        if ui.ctx().egui_wants_keyboard_input() || self.export.is_some() { return; }
        use egui::{Key::*, Modifiers as M};
        let k = |m: M, k| ui.input_mut(|i| i.consume_key(m, k));
        if k(M::COMMAND | M::SHIFT, Z) { self.hist.redo(&mut self.p); } if k(M::COMMAND, Z) { self.hist.undo(&mut self.p); }
        if k(M::COMMAND | M::SHIFT, S) { self.save(true); } if k(M::COMMAND, S) { self.save(false); } if k(M::COMMAND, O) { self.pick(); } if k(M::COMMAND, E) { self.ask_export(); } if k(M::COMMAND, D) { self.duplicate(); }
        if k(M::COMMAND, A) { self.sel = self.p.clips.iter().map(|c| c.id.clone()).collect(); }
        if k(M::NONE, Space) || k(M::NONE, K) { self.play_pause(); }
        if k(M::NONE, S) { self.split(); } if k(M::NONE, Q) { self.trim(true); } if k(M::NONE, W) { self.trim(false); } if k(M::NONE, T) { self.add_text(Text { s: tr("Your text").into(), ..Default::default() }, 3.0, self.now); }
        if k(M::NONE, M) { let t = self.p.q(self.now); if let Some(i) = self.p.markers.iter().position(|m| (m - t).abs() < EPS) { self.p.markers.remove(i); } else { self.p.markers.push(t); } }
        if k(M::SHIFT, Delete) || k(M::SHIFT, Backspace) { self.delete(true); } if k(M::NONE, Delete) || k(M::NONE, Backspace) { self.delete(false); }
        let f = self.p.frame();
        if k(M::SHIFT, ArrowRight) { self.seek(self.now + 1.0); } if k(M::SHIFT, ArrowLeft) { self.seek(self.now - 1.0); } if k(M::NONE, ArrowRight) { self.seek(self.p.q(self.now) + f); } if k(M::NONE, ArrowLeft) { self.seek(self.p.q(self.now) - f); }
        if k(M::NONE, Home) { self.seek(0.0); } if k(M::NONE, End) { self.seek(self.p.duration()); } if k(M::NONE, Escape) { self.sel.clear(); }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        self.receive();
        self.keys(ui);
        let time = ui.input(|i| i.time);
        if let Some(pl) = &mut self.playing {
            let (t, e) = (pl.time(), pl.error());
            self.now = t.min(self.p.duration());
            if let Some(e) = e { self.asks.push(Ask::Toast(e)); }
            if t >= self.p.duration() { self.playing = None; }
            ui.ctx().request_repaint();
        }
        egui::Panel::bottom("timeline").resizable(true).default_size(286.0).size_range(150.0..=620.0).frame(egui::Frame::new().fill(PANEL)).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| ui.horizontal(|ui| {
                let on = !self.sel.is_empty();
                if ui.button(tr("Split")).clicked() { self.split(); } if ui.button(tr("Trim start")).clicked() { self.trim(true); } if ui.button(tr("Trim end")).clicked() { self.trim(false); }
                if ui.add_enabled(on, egui::Button::new(tr("Delete"))).clicked() { self.delete(false); } if ui.add_enabled(on, egui::Button::new(tr("Ripple delete"))).clicked() { self.delete(true); } if ui.add_enabled(on, egui::Button::new(tr("Duplicate"))).clicked() { self.duplicate(); }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("+").clicked() { self.line.scale *= 1.4; } if ui.button(tr("Fit")).clicked() { self.line.refit(); } if ui.button("-").clicked() { self.line.scale /= 1.4; }
                    if ui.button(tr("+ Audio track")).clicked() { self.p.add_track("a", false); } if ui.button(tr("+ Video track")).clicked() { self.p.add_track("v", false); }
                    ui.toggle_value(&mut self.line.snap, tr("Snap"));
                });
            }));
            if let Some(t) = self.line.ui(ui, &mut self.p, &mut self.sel, self.now, self.playing.is_some(), &self.strips) { self.pause(); self.now = t.clamp(0.0, self.p.duration()); }
        });
        egui::Panel::left("rail").exact_size(262.0).resizable(false).show(ui, |ui| self.library(ui));
        egui::Panel::right("inspect").exact_size(316.0).resizable(false).show(ui, |ui| { egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.inspector(ui)); });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| self.stage(ui));
        self.export_ui(ui.ctx());
        self.recover_ui(ui.ctx());

        self.sel.retain(|s| self.p.clips.iter().any(|c| c.id == *s));
        let busy = ui.input(|i| i.pointer.any_down());
        if self.hist.settle(&self.p, busy) { self.dirty = true; self.autosave_at = time + 5.0; }
        if self.dirty && self.autosave_at > 0.0 && time > self.autosave_at { self.autosave_at = 0.0; let _ = crate::store::write(&crate::store::recovery(), self.p.to_json().as_bytes()); }
        if self.autosave_at > 0.0 { ui.ctx().request_repaint_after(std::time::Duration::from_secs(1)); }
        if *self.arc != self.p { self.arc = Arc::new(self.p.clone()); if let Some(pl) = &self.playing { pl.update(self.arc.clone()); } }
    }
    fn stage(&mut self, ui: &mut Ui) {
        egui::Panel::bottom("transport").exact_size(40.0).show(ui, |ui| ui.horizontal_centered(|ui| {
            ui.label(RichText::new(clock(self.now, self.p.fps)).color(TEXT).monospace());
            let w = ui.available_width();
            ui.add_space((w / 2.0 - 90.0).max(0.0));
            if ui.button("|<").clicked() { self.seek(0.0); }
            if ui.add(egui::Button::new(RichText::new(tr(if self.playing.is_some() { "Pause" } else { "Play" })).font(semi(13.0))).min_size(vec2(76.0, 26.0))).clicked() { self.play_pause(); }
            if ui.button(">|").clicked() { self.seek(self.p.duration()); }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(clock(self.p.duration(), self.p.fps)).color(DIM).monospace()));
        }));
        let area = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(area, Sense::click_and_drag());
        if self.p.clips.is_empty() {
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| ui.vertical_centered(|ui| {
                ui.add_space(area.height() * 0.32);
                if self.pending > 0 { ui.spinner(); return; }
                ui.heading(RichText::new("Coffee").color(TEXT)); ui.label(tr("Drop clips here, or import some.")); ui.add_space(6.0);
                if ui.add(egui::Button::new(RichText::new(tr("Import media")).color(BG).font(semi(14.0))).fill(ACCENT)).clicked() { self.pick(); }
            }));
            return;
        }
        let r = fit(area.shrink(12.0), vec2(self.p.w as f32, self.p.h as f32));
        let k = (ui.ctx().pixels_per_point() * r.width() / self.p.w as f32).min(1.0).min(if self.playing.is_some() { 960.0 / self.p.w.max(self.p.h) as f32 } else { 1600.0 / self.p.w.max(self.p.h) as f32 });
        let (w, h) = (((self.p.w as f32 * k) as usize / 2 * 2).max(16), ((self.p.h as f32 * k) as usize / 2 * 2).max(16));
        let live = if *self.arc == self.p { self.arc.clone() } else { Arc::new(self.p.clone()) };
        let t = self.now.min(self.p.duration() - self.p.frame() * 0.5).max(0.0);
        let n = (t * self.p.fps + 1e-6).floor() as u64;
        let same = self.asked.as_ref().is_some_and(|a| Arc::ptr_eq(&a.0, &live) && (a.1, a.2, a.3) == (n, w, h));
        if !same { self.arc = live.clone(); self.jobs.put(Job { p: live.clone(), t: n as f64 / self.p.fps, w, h }); self.asked = Some((live, n, w, h)); if let Some(pl) = &self.playing { pl.update(self.arc.clone()); } }
        match &self.frame { Some(f) => { ui.painter().image(f.id(), r, photo_tab::FULL, Color32::WHITE); } None => { ui.painter().rect_filled(r, 0.0, Color32::BLACK); } }
        // drag the selected picture or title around
        let id = self.sel.first().cloned().filter(|i| self.p.clip(i).is_some_and(|c| !matches!(c.kind, Kind::Audio | Kind::Adjust) && self.now >= c.start && self.now <= c.end()));
        if let Some(id) = id {
            let lt = self.now - self.p.clip(&id).map_or(0.0, |c| c.start);
            if resp.drag_started() { self.clip_drag = self.p.clip(&id).map(|c| (c.val("x", lt), c.val("y", lt))); }
            if let Some((x, y)) = &mut self.clip_drag { if resp.dragged() {
                *x += (resp.drag_delta().x / r.width() * 100.0) as f64; *y += (resp.drag_delta().y / r.height() * 100.0) as f64;
                let s = |v: f64| if v.abs() < 1.2 { 0.0 } else { v };
                let (sx, sy) = (s(*x), s(*y));
                for (hit, a, b) in [(sx == 0.0, pos2(r.center().x, r.top()), pos2(r.center().x, r.bottom())), (sy == 0.0, pos2(r.left(), r.center().y), pos2(r.right(), r.center().y))] { if hit { ui.painter().line_segment([a, b], Stroke::new(1.0, ACCENT)); } }
                self.p.set_val(&id, "x", sx, lt); self.p.set_val(&id, "y", sy, lt);
            } }
            if resp.drag_stopped() { self.clip_drag = None; }
        }
    }

    fn library(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        segmented(ui, &mut self.panel, &[(Panel::Media, "Media"), (Panel::Text, "Text"), (Panel::Transitions, "Transitions"), (Panel::Looks, "Looks"), (Panel::Effects, "Effects")]);
        ui.separator();
        let sel = self.sel.first().cloned();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.panel {
            Panel::Media => {
                if ui.add_sized([ui.available_width(), 30.0], egui::Button::new(tr("Import media"))).clicked() { self.pick(); }
                if self.pending > 0 { ui.spinner(); }
                let mut add = None;
                egui::Grid::new("bin").num_columns(2).spacing([8.0, 8.0]).show(ui, |ui| for (i, m) in self.p.media.iter().enumerate() {
                    if photo_tab::look_card(ui, &m.name, self.strips.get(&m.id).and_then(|s| s.thumbs.first()), false, 112.0) { add = Some(m.clone()); }
                    if i % 2 == 1 { ui.end_row(); }
                });
                if let Some(m) = add { self.place(&m); }
            }
            Panel::Text => {
                for (n, font, size, anim) in [("Add text", "Inter", 9.0, "none"), ("Гарчиг / Title", "Inter Black", 14.0, "up"), ("Playfair", "Playfair Display", 11.0, "fade"), ("Caveat", "Caveat", 12.0, "pop"), ("Typewriter", "Courier Prime", 7.0, "type")] {
                    if ui.add_sized([ui.available_width(), 36.0], egui::Button::new(tr(n))).clicked() { self.add_text(Text { s: tr("Your text").into(), font: font.into(), size, anim: anim.into(), ..Default::default() }, 3.0, self.now); }
                }
                ui.separator();
                if ui.add_sized([ui.available_width(), 30.0], egui::Button::new(tr("Import captions"))).clicked() { if let Some(f) = rfd::FileDialog::new().add_filter("Captions", &["srt", "vtt"]).pick_file() { self.captions(&f); } }
            }
            Panel::Transitions => {
                ui.label(tr("Click a clip first, then pick how it comes in."));
                let cur = sel.as_ref().and_then(|i| self.p.clip(i)).and_then(|c| c.tr.as_ref()).map_or("none".to_string(), |t| t.kind.clone());
                egui::Grid::new("tr").num_columns(2).spacing([6.0, 6.0]).show(ui, |ui| for (i, (k, n)) in TRANSITIONS.iter().enumerate() {
                    if ui.add_sized([116.0, 28.0], egui::Button::selectable(cur == *k, tr(n))).clicked() { match sel.as_ref().and_then(|i| self.p.clip_mut(i)).filter(|c| c.kind != Kind::Audio) { Some(c) => { let dur = c.tr.as_ref().map_or(0.6, |t| t.dur); c.tr = (*k != "none").then(|| Trans { kind: k.to_string(), dur, align: "center".into() }); let s = c.start; self.pause(); self.now = s.max(0.0); } None => self.toast(tr("Select a clip first")) } }
                    if i % 2 == 1 { ui.end_row(); }
                });
            }
            Panel::Looks => {
                let c = sel.as_ref().and_then(|i| self.p.clip(i)).filter(|c| !matches!(c.kind, Kind::Audio | Kind::Text)).cloned();
                let cur = c.as_ref().map(|c| c.look.clone()).unwrap_or_default();
                egui::Grid::new("lk").num_columns(2).spacing([6.0, 6.0]).show(ui, |ui| for (i, (id, n)) in std::iter::once(("none", "None")).chain(LOOKS.iter().map(|l| (l.0, l.1))).enumerate() {
                    if ui.add_sized([116.0, 32.0], egui::Button::selectable(cur == id, tr(n))).clicked() { match c.as_ref().and_then(|c| self.p.clip_mut(&c.id)) { Some(c) => c.look = id.into(), None => self.toast(tr("Select a clip first")) } }
                    if i % 2 == 1 { ui.end_row(); }
                });
            }
            Panel::Effects => {
                if ui.add_sized([ui.available_width(), 30.0], egui::Button::new(tr("Add adjustment layer"))).clicked() {
                    let (at, dur) = (self.p.q(self.now), 4.0);
                    let main = self.p.main_track();
                    let t = self.p.tracks.iter().find(|t| t.kind == "v" && !t.text && Some(&t.id) != main.as_ref() && self.p.free_at(&t.id, at, dur, "")).map(|t| t.id.clone()).unwrap_or_else(|| self.p.add_track("v", false));
                    let c = Clip { kind: Kind::Adjust, track: t, start: at, dur, ..Default::default() }; self.sel = vec![c.id.clone()]; self.p.clips.push(c);
                }
                ui.horizontal_wrapped(|ui| for s in crate::layers::SHAPES { if ui.button(format!("+ {}", tr(layers_ui::shape_name(s)))).clicked() { self.add_shape(s); } });
                ui.separator();
                egui::Grid::new("fx").num_columns(2).spacing([6.0, 6.0]).show(ui, |ui| for (i, (k, v)) in [("blur", 30.0), ("glow", 50.0), ("rgb", 40.0), ("pixel", 40.0), ("wave", 40.0), ("scan", 50.0), ("poster", 50.0), ("invert", 100.0), ("shake", 40.0), ("vignette", -50.0), ("grain", 40.0), ("sharpen", 40.0)].iter().enumerate() {
                    let on = sel.as_ref().and_then(|i| self.p.clip(i)).is_some_and(|c| c.p.contains_key(*k) || c.kf.contains_key(*k));
                    if ui.add_sized([116.0, 32.0], egui::Button::selectable(on, tr(prop(k).1))).clicked() { match &sel { Some(id) => { if let Some(c) = self.p.clip_mut(id) { c.kf.remove(*k); } self.p.set_val(id, k, if on { 0.0 } else { *v }, 0.0); } None => self.toast(tr("Select a clip first")) } }
                    if i % 2 == 1 { ui.end_row(); }
                });
            }
        });
    }
    /// Sliders for some properties, each with a keyframe diamond.
    fn props(&mut self, ui: &mut Ui, id: &str, keys: &[&str]) {
        for k in keys {
            let Some(c) = self.p.clip(id) else { return };
            let lt = (self.now - c.start).clamp(0.0, c.dur);
            let (_, label, lo, hi, def) = *prop(k);
            let (mut v, has, on) = (c.val(k, lt), c.kf.contains_key(*k), self.p.has_key(c, k, lt));
            ui.horizontal(|ui| {
                if slider_with(ui, label, &mut v, lo, hi, def, 24.0) { self.p.set_val(id, k, v, lt); }
                let (r, resp) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::click());
                let (q, s) = (r.center(), 4.5);
                let col = if on { ACCENT } else if has { Color32::from_rgb(150, 118, 60) } else { Color32::from_gray(74) };
                ui.painter().add(egui::Shape::convex_polygon(vec![q - vec2(0.0, s), q + vec2(s, 0.0), q + vec2(0.0, s), q - vec2(s, 0.0)], if on { col } else { Color32::TRANSPARENT }, Stroke::new(1.5, if resp.hovered() { TEXT } else { col })));
                if resp.clicked() { self.p.toggle_key(id, k, lt); }
                let half = 0.5 / self.p.fps;
                if on { resp.on_hover_text(tr("Right-click to change how it moves")).context_menu(|ui| for (e, n) in EASES {
                    let Some(q) = self.p.clip_mut(id).and_then(|c| c.kf.get_mut(*k)).and_then(|l| l.iter_mut().find(|q| (q.t - lt).abs() < half)) else { return };
                    let now = if q.lin { "lin" } else { q.ease.as_str() };
                    if ui.selectable_label(now == *e, tr(n)).clicked() { q.lin = *e == "lin"; q.ease = if q.lin { String::new() } else { e.to_string() }; ui.close(); }
                }); }
            });
        }
    }
    fn inspector(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        let Some(id) = self.sel.first().cloned() else { ui.label(tr("Select a clip to change it.")); self.last_ui(ui); return };
        let Some(c) = self.p.clip(&id).cloned() else { return };
        let title = c.text.as_ref().map(|_| tr("Text").to_string()).or_else(|| self.p.media_of(&c).map(|m| m.name.clone())).unwrap_or_else(|| tr("Effects").into());
        ui.add(egui::Label::new(RichText::new(title).font(semi(14.0)).color(TEXT)).truncate());
        ui.separator();
        ui.push_id(&id, |ui| {
            let visual = c.kind != Kind::Audio;
            if let Some(mut t) = c.text.clone() { section(ui, "Text", true, |ui| text_ui(ui, &mut t, true)); if let Some(m) = self.p.clip_mut(&id) { m.text = Some(t); } }
            if let Some(mut s) = c.shape.clone() { section(ui, "Shape", true, |ui| {
                ui.horizontal_wrapped(|ui| for k in crate::layers::SHAPES { if ui.selectable_label(s.kind == k, tr(layers_ui::shape_name(k))).clicked() { s.kind = k.into(); } });
                slider(ui, "Width", &mut s.w, 1.0, 200.0, 40.0); slider(ui, "Height", &mut s.h, 1.0, 200.0, 40.0);
                ui.horizontal(|ui| { ui.label(tr("Colour")); layers_ui::colour(ui, &mut s.color); });
            }); if let Some(m) = self.p.clip_mut(&id) { m.shape = Some(s); } }
            if visual && c.kind != Kind::Adjust {
                section(ui, "Transform", true, |ui| {
                    if !matches!(c.kind, Kind::Text | Kind::Shape) { let mut f = c.fit.clone(); if segmented(ui, &mut f, &[("fit".into(), "Fit"), ("fill".into(), "Fill"), ("blur".into(), "Blur")]) { if let Some(m) = self.p.clip_mut(&id) { m.fit = f; } } }
                    self.props(ui, &id, &["x", "y", "scale", "rot", "radius"]);
                    let name = |c: &Clip| c.name.clone().or_else(|| c.text.as_ref().map(|t| t.s.clone())).or_else(|| self.p.media_of(c).map(|m| m.name.clone())).unwrap_or_default();
                    let mut up = c.parent.clone();
                    egui::ComboBox::from_label(tr("Follows")).selected_text(up.as_ref().and_then(|i| self.p.clip(i)).map_or(tr("None").to_string(), name)).show_ui(ui, |ui| { ui.selectable_value(&mut up, None, tr("None")); for o in self.p.clips.iter().filter(|o| o.id != id && !matches!(o.kind, Kind::Audio | Kind::Adjust)) { ui.selectable_value(&mut up, Some(o.id.clone()), name(o)); } });
                    if up != c.parent { if let Some(m) = self.p.clip_mut(&id) { m.parent = up; } }
                    if let Some(m) = self.p.clip_mut(&id) { ui.horizontal(|ui| { ui.label(tr("Flip")); ui.toggle_value(&mut m.flip_h, tr("Horizontal")); ui.toggle_value(&mut m.flip_v, tr("Vertical")); }); }
                });
            }
            if c.timed() { section(ui, "Speed", false, |ui| { let mut s = c.speed; if slider(ui, "Speed", &mut s, 0.1, 4.0, 1.0) { self.p.set_speed(&id, s); } ui.horizontal(|ui| for v in [0.5, 1.0, 1.5, 2.0, 4.0] { if ui.button(format!("{v}x")).clicked() { self.p.set_speed(&id, v); } }); }); }
            if c.timed() && self.p.media_of(&c).is_some_and(|m| m.has_audio) { section(ui, "Audio", true, |ui| { self.props(ui, &id, &["vol"]); if let Some(m) = self.p.clip_mut(&id) { let d = m.dur.min(10.0); slider(ui, "Fade in", &mut m.fade_in, 0.0, d, 0.0); slider(ui, "Fade out", &mut m.fade_out, 0.0, d, 0.0); for k in ["bass", "treble"] { let q = prop(k); let mut v = m.val(k, 0.0); if slider(ui, q.1, &mut v, q.2, q.3, 0.0) { m.p.insert(k.into(), v); } } } }); }
            else if visual { section(ui, "Fade", false, |ui| if let Some(m) = self.p.clip_mut(&id) { let d = m.dur.min(10.0); slider(ui, "Fade in", &mut m.fade_in, 0.0, d, 0.0); slider(ui, "Fade out", &mut m.fade_out, 0.0, d, 0.0); }); }
            if c.media.is_some() { if let Some(t) = section(ui, "Other programs", false, |ui| layers_ui::programs(ui, &mut self.programs, &mut self.new_program, true)).flatten() { self.run_program(&id, t); } }
            if visual {
                if c.kind != Kind::Text { section(ui, "Colour", true, |ui| { if c.look != "none" { self.props(ui, &id, &["lookAmt"]); } if c.grade.is_some() && ui.button(tr("Remove photo colours")).clicked() { if let Some(m) = self.p.clip_mut(&id) { m.grade = None; } } self.props(ui, &id, &["exposure", "contrast", "highlights", "shadows", "temp", "tint", "vibrance", "saturation", "fade"]); }); }
                section(ui, "Effects", false, |ui| self.props(ui, &id, &["blur", "sharpen", "glow", "vignette", "grain", "rgb", "pixel", "wave", "scan", "poster", "invert", "shake"]));
                section(ui, "Blending", false, |ui| { self.props(ui, &id, &["opacity"]); if let Some(m) = self.p.clip_mut(&id) { ui.horizontal_wrapped(|ui| for b in BLENDS { if ui.selectable_label(m.blend == *b, *b).clicked() { m.blend = b.to_string(); } }); } });
                if c.kind != Kind::Adjust { section(ui, "Crop", false, |ui| self.props(ui, &id, &["cropL", "cropR", "cropT", "cropB"])); }
                if matches!(c.kind, Kind::Video | Kind::Image) { section(ui, "Green screen", false, |ui| { let mut on = c.key.is_some(); let mut col = hex(c.key.as_deref().unwrap_or("#00b140")); ui.horizontal(|ui| { let a = ui.checkbox(&mut on, tr("On")).changed(); let b = ui.color_edit_button_srgb(&mut col).changed(); if a || b { if let Some(m) = self.p.clip_mut(&id) { m.key = on.then(|| format!("#{:02x}{:02x}{:02x}", col[0], col[1], col[2])); } } }); if on { self.props(ui, &id, &["keySim", "keySoft", "keySpill"]); } }); }
                if c.tr.is_some() { section(ui, "Transition", true, |ui| if let Some(t) = self.p.clip_mut(&id).and_then(|m| m.tr.as_mut()) { ui.label(tr(TRANSITIONS.iter().find(|x| x.0 == t.kind).map_or("", |x| x.1))); slider(ui, "Length", &mut t.dur, 0.1, 3.0, 0.6); }); }
            }
        });
        ui.add_space(20.0);
    }
    fn last_ui(&mut self, ui: &mut Ui) { if let Some(f) = self.last_export.clone() { ui.separator(); ui.label(f.file_name().unwrap_or_default().to_string_lossy().to_string()); if ui.button(tr("Show in folder")).clicked() { reveal(&f); } } }
    fn export_ui(&mut self, ctx: &egui::Context) {
        let Some(o) = &mut self.export else { return };
        let (mut go, mut close) = (false, false);
        let frac = self.running.as_ref().map(|r| f32::from_bits(r.progress.load(Relaxed)));
        egui::Modal::new(egui::Id::unique("export")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(RichText::new(tr(if frac.is_some() { "Exporting" } else { "Export" })).color(TEXT));
            ui.add_space(6.0);
            if let Some(f) = frac {
                ui.add(egui::ProgressBar::new(f).show_percentage().fill(ACCENT));
                if ui.button(tr("Cancel")).clicked() { if let Some(r) = &self.running { r.cancel.store(true, Relaxed); } }
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            ui.label(tr("Frame size"));
            let (w, h) = (self.p.w as f64, self.p.h as f64);
            ui.horizontal(|ui| for s in [720.0, 1080.0, 1440.0, 2160.0] { let k = s / w.min(h); let n = ((w * k / 2.0).round() as usize * 2, (h * k / 2.0).round() as usize * 2); if ui.selectable_label((o.w, o.h) == n, format!("{s}p")).clicked() { (o.w, o.h) = n; } });
            ui.label(RichText::new(format!("{} x {}", o.w, o.h)).small());
            ui.label(tr("Frames per second"));
            ui.horizontal(|ui| for f in [24.0, 25.0, 30.0, 50.0, 60.0] { if ui.selectable_label(o.fps == f, format!("{f}")).clicked() { o.fps = f; } });
            let mut q = o.quality as f64; if slider(ui, "Quality", &mut q, 20.0, 100.0, 75.0) { o.quality = q as u8; }
            ui.checkbox(&mut o.hevc, tr("Smaller file (HEVC)"));
            ui.add_space(10.0);
            ui.horizontal(|ui| { if ui.add(egui::Button::new(RichText::new(tr("Export")).color(BG)).fill(TEXT)).clicked() { go = true; } if ui.button(tr("Cancel")).clicked() { close = true; } });
        });
        if close { self.export = None; }
        if go { if let Some(f) = rfd::FileDialog::new().set_file_name(format!("{}.mp4", self.p.name)).add_filter("MP4", &["mp4"]).save_file() {
            let (Some(o), p) = (&mut self.export, self.arc.clone()) else { return };
            o.path = if ext(&f) == "mp4" { f } else { f.with_extension("mp4") };
            let (o, tx, ctx) = (export::Opts { path: o.path.clone(), ..*o }, self.tx.clone(), self.ctx.clone());
            let r = Running { progress: Default::default(), cancel: Default::default() };
            let (pr, ca) = (r.progress.clone(), r.cancel.clone());
            self.running = Some(r);
            std::thread::spawn(move || { let e = export::run(&p, &o, &|f| pr.store(f.to_bits(), Relaxed), &ca).map(|_| o.path); let e = if ca.load(Relaxed) { Err(tr("Export cancelled").into()) } else { e }; let _ = tx.send(Msg::Exported(e)); ctx.request_repaint(); });
        } }
    }
    fn recover_ui(&mut self, ctx: &egui::Context) {
        if self.recovered.is_none() { return; }
        let mut pick = None;
        egui::Modal::new(egui::Id::unique("recover")).show(ctx, |ui| { ui.set_width(360.0); ui.heading(RichText::new(tr("Pick up where you left off?")).color(TEXT)); ui.label(tr("Coffee closed before this project was saved.")); ui.add_space(8.0); ui.horizontal(|ui| { if ui.button(tr("Restore")).clicked() { pick = Some(true); } if ui.button(tr("Discard")).clicked() { pick = Some(false); } }); });
        match pick { Some(true) => if let Some(p) = self.recovered.take() { self.replace(p); self.dirty = true; self.autosave_at = 1.0; }, Some(false) => { self.recovered = None; let _ = std::fs::remove_file(crate::store::recovery()); } None => {} }
    }
}
impl Drop for VideoTab { fn drop(&mut self) { self.jobs.close(); } }

pub fn text_ui(ui: &mut Ui, t: &mut Text, moving: bool) {
    ui.add(egui::TextEdit::multiline(&mut t.s).desired_rows(3).desired_width(f32::INFINITY));
    egui::ComboBox::from_label(tr("Font")).selected_text(&t.font).show_ui(ui, |ui| for f in FONTS { ui.selectable_value(&mut t.font, f.to_string(), *f); });
    slider(ui, "Size", &mut t.size, 1.0, 40.0, 9.0);
    let colour = |ui: &mut Ui, c: &mut String| { let mut v = hex(c); if ui.color_edit_button_srgb(&mut v).changed() { *c = format!("#{:02x}{:02x}{:02x}", v[0], v[1], v[2]); } };
    ui.horizontal(|ui| { ui.label(tr("Colour")); colour(ui, &mut t.color); ui.checkbox(&mut t.boxed, tr("Box")); if t.boxed { colour(ui, &mut t.box_color); } });
    segmented(ui, &mut t.align, &[("left".into(), "Left"), ("center".into(), "Center"), ("right".into(), "Right")]);
    slider(ui, "Outline", &mut t.outline, 0.0, 100.0, 0.0);
    if t.outline > 0.0 { colour(ui, &mut t.outline_color); }
    slider(ui, "Shadow", &mut t.shadow, 0.0, 100.0, 40.0);
    if !moving { return; }
    ui.label(tr("Animation"));
    segmented(ui, &mut t.anim, &TEXT_ANIMS.iter().map(|a| (a.0.to_string(), a.1)).collect::<Vec<_>>());
    if t.anim != "none" { slider(ui, "Length", &mut t.anim_dur, 0.1, 3.0, 0.5); }
}
fn reveal(f: &std::path::Path) {
    let _ = if cfg!(target_os = "macos") { std::process::Command::new("open").arg("-R").arg(f).spawn() } else if cfg!(windows) { std::process::Command::new("explorer").arg(format!("/select,{}", f.display())).spawn() } else { std::process::Command::new("xdg-open").arg(f.parent().unwrap_or(f)).spawn() };
}
