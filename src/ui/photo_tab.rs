//! The Photo tab: open, adjust, mask, heal, crop, save.
use super::layers_ui::{Act, Brush, Want};
use super::*;
use crate::layers::{Layer, LayerKind, Stroke as Paint};
use crate::grade::{Adj, BANDS, LOOKS};
use crate::photo::{self, Edit, Heal, Mask, MaskKind, Photo};
use egui::{ColorImage, TextureHandle, TextureOptions};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Clone, Copy, PartialEq)]
enum Tool { None, Crop, Heal, Mask(usize), Layer(usize, Act) }
struct Job { photo: Arc<Photo>, edit: Edit, view: [f32; 4], w: usize, h: usize }
enum Msg { Loaded(PathBuf, Result<Arc<Photo>, String>), Frame([f32; 4], usize, usize, Vec<[u8; 3]>), Look(usize, usize, usize, Vec<[u8; 3]>), Thumb(PathBuf, usize, usize, Vec<[u8; 3]>), Saved(Result<PathBuf, String>), Tool(String, Result<PathBuf, String>) }
type Hist = [[u32; 256]; 3];

pub struct PhotoTab {
    files: Vec<PathBuf>, thumbs: std::collections::HashMap<PathBuf, TextureHandle>, at: usize,
    photo: Option<Arc<Photo>>, loading: bool, edit: Edit, hist: History<Edit>, tool: Tool, before: bool, band: usize,
    zoom: f32, centre: [f32; 2], aspect: usize, shown: Option<([f32; 4], TextureHandle)>, asked: Option<(Edit, [f32; 4], usize, usize)>,
    looks: Vec<Option<TextureHandle>>, bars: Option<Box<Hist>>, drag: Option<Grab>, spot: f32, saving: bool, brush: Brush, programs: Vec<crate::tools::Tool>, new_program: crate::tools::Tool, checked: f64,
    jobs: Latest<Job>, tx: Sender<Msg>, rx: Receiver<Msg>, ctx: egui::Context, pub asks: Vec<Ask>,
}
#[derive(Clone, Copy)]
enum Grab { Pan, Layer([f32; 2]), Stroke, Crop(usize, [f32; 4], [f32; 2]), HealFrom(usize), MaskA(usize), MaskB(usize) }
const SHAPES: [(&str, f32); 7] = [("Free", 0.0), ("Original", -1.0), ("1:1", 1.0), ("4:5", 0.8), ("3:2", 1.5), ("16:9", 16.0 / 9.0), ("9:16", 9.0 / 16.0)];

fn image(w: usize, h: usize, px: &[[u8; 3]]) -> ColorImage { ColorImage::from_rgb([w, h], px.as_flattened()) }

impl PhotoTab {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let jobs: Latest<Job> = Default::default();
        let (j, t, c) = (jobs.clone(), tx.clone(), ctx.clone());
        std::thread::spawn(move || { let mut last: Option<(Arc<Photo>, Edit, [f32; 4], usize, usize, Vec<[u8; 3]>)> = None; while let Some(mut q) = j.take() {
            // painting only changes the layers, so the developed photo under them is kept
            let layers = std::mem::take(&mut q.edit.layers);
            let same = last.as_ref().is_some_and(|l| Arc::ptr_eq(&l.0, &q.photo) && l.1 == q.edit && (l.2, l.3, l.4) == (q.view, q.w, q.h));
            if !same { let px = photo::develop(&q.photo, &q.edit, q.view, q.w, q.h); last = Some((q.photo.clone(), q.edit.clone(), q.view, q.w, q.h, px)); }
            let mut px = last.as_ref().map(|l| l.5.clone()).unwrap_or_default();
            q.edit.layers = layers;
            crate::layers::draw(&mut px, &q.photo, &q.edit, q.view, q.w, q.h);
            if t.send(Msg::Frame(q.view, q.w, q.h, px)).is_err() { break; }
            c.request_repaint();
        } });
        let edit = Edit::default();
        PhotoTab { files: vec![], thumbs: Default::default(), at: 0, photo: None, loading: false, hist: History::new(&edit), edit, tool: Tool::None, before: false, band: 0, zoom: 1.0, centre: [0.5; 2], aspect: 0, shown: None, asked: None, looks: vec![], bars: None, drag: None, spot: 0.02, saving: false, brush: Brush::default(), programs: crate::tools::load(), new_program: crate::tools::Tool { name: String::new(), command: String::new() }, checked: 0.0, jobs, tx, rx, ctx: ctx.clone(), asks: vec![] }
    }
    pub fn open(&mut self, paths: Vec<PathBuf>) {
        let Some(first) = paths.first().cloned() else { return };
        for p in paths { if !self.files.contains(&p) { self.files.push(p); } }
        self.at = self.files.iter().position(|f| *f == first).unwrap_or(0);
        self.load();
    }
    pub fn strokes(&self) -> usize { self.edit.layers.iter().map(|l| if let LayerKind::Paint { strokes } = &l.kind { strokes.len() } else { 0 }).sum() }
    pub fn ready(&self) -> bool { self.shown.is_some() && self.looks.iter().flatten().count() == LOOKS.len() }
    fn load(&mut self) {
        self.save_edit();
        let Some(p) = self.files.get(self.at).cloned() else { return };
        self.loading = true; self.photo = None; self.shown = None; self.asked = None; self.looks.clear(); self.bars = None; self.tool = Tool::None; self.zoom = 1.0; self.centre = [0.5; 2];
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let r = photo::load(&p).map(Arc::new);
            let done = r.as_ref().ok().cloned();
            let _ = tx.send(Msg::Loaded(p.clone(), r));
            ctx.request_repaint();
            let Some(ph) = done else { return };
            let e = Edit::default();
            let (w, h) = photo::out_size(&ph, &e);
            let k = 150.0 / w.max(h) as f32;
            let (tw, th) = (((w as f32 * k) as usize).max(1), ((h as f32 * k) as usize).max(1));
            let _ = tx.send(Msg::Thumb(p, tw, th, photo::render(&ph, &e, [0.0, 0.0, 1.0, 1.0], tw, th)));
            for (i, l) in LOOKS.iter().enumerate() { let e = Edit { look: l.0.into(), ..Edit::default() }; let _ = tx.send(Msg::Look(i, tw, th, photo::render(&ph, &e, [0.0, 0.0, 1.0, 1.0], tw, th))); }
            ctx.request_repaint();
        });
    }
    pub fn save_edit(&self) { if let Some(p) = &self.photo { if self.edit != Edit::default() || crate::store::load_edit(&p.path).is_some() { crate::store::save_edit(&p.path, &self.edit); } } }
    fn receive(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Loaded(p, r) if self.files.get(self.at) == Some(&p) => {
                    self.loading = false;
                    match r {
                        Ok(ph) => { self.edit = crate::store::load_edit(&p).unwrap_or_default(); self.hist = History::new(&self.edit); self.photo = Some(ph); }
                        Err(e) => { self.files.remove(self.at); self.at = 0; self.asks.push(Ask::Toast(e)); }
                    }
                }
                Msg::Frame(v, w, h, px) if self.photo.is_some() => { if v == [0.0, 0.0, 1.0, 1.0] { self.bars = Some(Box::new(photo::histogram(&px))); } let t = self.ctx.load_texture("photo", image(w, h, &px), TextureOptions::LINEAR); self.shown = Some((v, t)); }
                Msg::Look(i, w, h, px) => { if self.looks.len() != LOOKS.len() { self.looks = vec![None; LOOKS.len()]; } self.looks[i] = Some(self.ctx.load_texture("look", image(w, h, &px), TextureOptions::LINEAR)); }
                Msg::Thumb(p, w, h, px) => { let t = self.ctx.load_texture("thumb", image(w, h, &px), TextureOptions::LINEAR); self.thumbs.insert(p, t); }
                Msg::Tool(name, r) => { self.saving = false; match r { Ok(f) => { self.edit.layers.push(Layer { name, at: self.middle(), kind: LayerKind::Image { rev: crate::tools::changed(&f), path: f.to_string_lossy().into() }, ..Default::default() }); self.tool = Tool::Layer(self.edit.layers.len() - 1, Act::Move); } Err(e) => self.asks.push(Ask::Toast(e)) } }
                Msg::Saved(r) => { self.saving = false; self.asks.push(Ask::Toast(match r { Ok(p) => format!("{}: {}", tr("Saved"), p.file_name().unwrap_or_default().to_string_lossy()), Err(e) => e })); }
                _ => {}
            }
        }
    }
    fn pick(&mut self) { let mut e: Vec<String> = photo::EXTS.iter().map(|s| s.to_string()).collect(); e.extend(photo::EXTS.iter().map(|s| s.to_uppercase())); if let Some(f) = rfd::FileDialog::new().add_filter("Photos", &e).pick_files() { self.open(f); } }
    fn export(&mut self) {
        let Some(ph) = self.photo.clone() else { return };
        let name = format!("{}-edited.jpg", ph.path.file_stem().unwrap_or_default().to_string_lossy());
        let Some(to) = rfd::FileDialog::new().set_file_name(name).add_filter("JPEG", &["jpg", "jpeg"]).add_filter("PNG", &["png"]).add_filter("TIFF", &["tif", "tiff"]).add_filter("WebP", &["webp"]).save_file() else { return };
        self.save_to(to, None);
    }
    fn save_to(&mut self, to: PathBuf, then: Option<()>) {
        let Some(ph) = self.photo.clone() else { return };
        self.saving = true;
        let (e, tx, ctx) = (self.edit.clone(), self.tx.clone(), self.ctx.clone());
        let r = move || photo::save(&ph, &e, &to, 93, None).map(|_| to);
        if then.is_some() { match r() { Ok(p) => self.asks.push(Ask::StillToVideo(p)), Err(e) => self.asks.push(Ask::Toast(e)) } self.saving = false; return; }
        std::thread::spawn(move || { let _ = tx.send(Msg::Saved(r())); ctx.request_repaint(); });
    }

    fn middle(&self) -> [f32; 2] { self.photo.as_ref().map_or([0.5; 2], |p| photo::src_uv(p, &self.edit, 0.5, 0.5)) }
    /// Hand the finished picture to another program. What comes back becomes a new layer.
    fn run_program(&mut self, t: crate::tools::Tool) {
        let Some(ph) = self.photo.clone() else { return };
        self.saving = true;
        let (e, tx, ctx) = (self.edit.clone(), self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let d = crate::store::dir().join("layers"); let _ = std::fs::create_dir_all(&d);
            let id = crate::model::uid();
            let (i, o) = (d.join(format!("{id}.png")), d.join(format!("{id}-out.png")));
            let r = photo::save(&ph, &e, &i, 100, None).and_then(|_| crate::tools::run(&t, &i, &o));
            let _ = tx.send(Msg::Tool(t.name, r)); ctx.request_repaint();
        });
    }
    /// Notice when another program saves a picture that is used as a layer.
    fn watch(&mut self, time: f64) {
        if time < self.checked { return; }
        self.checked = time + 1.0;
        let mut any = false;
        for l in &mut self.edit.layers { if let LayerKind::Image { path, rev } = &mut l.kind { any = true; let n = crate::tools::changed(std::path::Path::new(path)); if n > *rev { *rev = n; } } }
        if any { self.ctx.request_repaint_after(std::time::Duration::from_secs(1)); }
    }
    pub fn toolbar(&mut self, ui: &mut Ui) {
        if ui.button(tr("Open")).clicked() { self.pick(); }
        let (u, r) = self.hist.can();
        if ui.add_enabled(u, egui::Button::new(tr("Undo"))).clicked() { self.hist.undo(&mut self.edit); }
        if ui.add_enabled(r, egui::Button::new(tr("Redo"))).clicked() { self.hist.redo(&mut self.edit); }
        if self.photo.is_some() {
            if ui.button(tr("Auto")).clicked() { if let Some(p) = &self.photo { self.edit.adj = photo::auto(p, &self.edit); } }
            self.before = ui.add(egui::Button::new(tr("Before")).sense(Sense::click_and_drag())).is_pointer_button_down_on();
            if ui.button(tr("Reset")).clicked() { self.edit = Edit::default(); self.tool = Tool::None; }
        }
    }
    pub fn toolbar_right(&mut self, ui: &mut Ui) {
        let on = self.photo.is_some() && !self.saving;
        if ui.add_enabled(on, egui::Button::new(RichText::new(tr("Export")).color(BG).font(semi(13.0))).fill(TEXT)).clicked() { self.export(); }
        if ui.add_enabled(on, egui::Button::new(tr("Send to video"))).clicked() {
            let d = crate::store::dir().join("stills");
            let _ = std::fs::create_dir_all(&d);
            let stem = self.files.get(self.at).and_then(|f| f.file_stem()).unwrap_or_default().to_string_lossy().to_string();
            self.save_to(d.join(format!("{stem}-{}.jpg", crate::model::uid())), Some(()));
        }
        if ui.add_enabled(on, egui::Button::new(tr("Use in video"))).clicked() { let e = &self.edit; let a = crate::grade::look(&e.look).map_or(e.adj.clone(), |l| e.adj.with_look(l, e.look_amt / 100.0)); self.asks.push(Ask::GradeToVideo(Box::new(a))); }
        if self.saving { ui.spinner(); }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        self.receive();
        self.watch(ui.input(|i| i.time));
        let typing = ui.ctx().egui_wants_keyboard_input();
        if !typing {
            use egui::{Key, Modifiers};
            let (undo, redo, open, save) = ui.input_mut(|i| { let redo = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z); (i.consume_key(Modifiers::COMMAND, Key::Z), redo, i.consume_key(Modifiers::COMMAND, Key::O), i.consume_key(Modifiers::COMMAND, Key::E)) });
            if undo { self.hist.undo(&mut self.edit); } if redo { self.hist.redo(&mut self.edit); } if open { self.pick(); } if save { self.export(); }
            if ui.input(|i| i.key_down(Key::Backslash)) { self.before = true; }
            if ui.input(|i| i.key_pressed(Key::Escape)) { self.tool = Tool::None; }
            let step = ui.input(|i| i.key_pressed(Key::ArrowRight) as i32 - i.key_pressed(Key::ArrowLeft) as i32);
            if step != 0 && !self.files.is_empty() { let n = (self.at as i32 + step).clamp(0, self.files.len() as i32 - 1) as usize; if n != self.at { self.at_change(n); } }
        }
        if self.photo.is_some() {
            egui::Panel::left("looks").exact_size(196.0).resizable(false).show(ui, |ui| self.looks_ui(ui));
            egui::Panel::right("adjust").exact_size(312.0).resizable(false).show(ui, |ui| { egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.controls(ui)); });
        }
        if self.files.len() > 1 { egui::Panel::bottom("strip").exact_size(76.0).show(ui, |ui| self.strip(ui)); }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| self.canvas(ui));
        let busy = ui.input(|i| i.pointer.any_down());
        if self.hist.settle(&self.edit, busy) { self.save_edit(); }
    }
    fn at_change(&mut self, n: usize) { self.save_edit(); self.at = n; self.photo = None; self.load(); }
    fn strip(&mut self, ui: &mut Ui) {
        let mut go = None;
        egui::ScrollArea::horizontal().show(ui, |ui| ui.horizontal_centered(|ui| for (i, f) in self.files.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(88.0, 60.0), Sense::click());
            ui.painter().rect_filled(r, 4.0, RAISED);
            match self.thumbs.get(f) { Some(t) => { ui.painter().image(t.id(), fit(r.shrink(3.0), t.resolution_vec2()), FULL, Color32::WHITE); } None => { ui.painter().with_clip_rect(r.shrink(4.0)).text(r.center(), Align2::CENTER_CENTER, f.file_name().unwrap_or_default().to_string_lossy(), FontId::proportional(10.0), DIM); } }
            if i == self.at { outline(ui, r, ACCENT); }
            if resp.clicked() { go = Some(i); }
        }));
        if let Some(i) = go { if i != self.at { self.at_change(i); } }
    }
    fn looks_ui(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        ui.label(RichText::new(tr("Looks")).font(semi(13.0)).color(TEXT));
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| egui::Grid::new("lk").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            let mut n = 0;
            for (i, l) in LOOKS.iter().enumerate() {
                if look_card(ui, tr(l.1), self.looks.get(i).and_then(|t| t.as_ref()), self.edit.look == l.0, 84.0) { self.edit.look = if self.edit.look == l.0 { String::new() } else { l.0.into() }; self.edit.look_amt = 100.0; }
                n += 1; if n % 2 == 0 { ui.end_row(); }
            }
        }));
    }
    fn controls(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        if let Some(h) = &self.bars { histogram_ui(ui, h); }
        let file = self.photo.as_ref().map(|p| { let (w, h) = photo::out_size(p, &self.edit); format!("{} x {}  {}", w, h, p.camera) }).unwrap_or_default();
        ui.label(RichText::new(file).small().color(DIM));
        ui.horizontal(|ui| for (t, n) in [(Tool::Crop, "Crop"), (Tool::Heal, "Heal")] { if ui.selectable_label(self.tool == t, tr(n)).clicked() { self.tool = if self.tool == t { Tool::None } else { t }; self.zoom = 1.0; } });
        ui.separator();
        match self.tool {
            Tool::Crop => { self.crop_ui(ui); ui.separator(); }
            Tool::Heal => { ui.label(tr("Click a spot to remove it. Drag the pale ring to choose where to copy from.")); let mut s = self.spot * 1000.0; if slider32(ui, "Size", &mut s, 3.0, 120.0, 20.0) { self.spot = s / 1000.0; } if !self.edit.heals.is_empty() && ui.button(tr("Undo")).clicked() { self.edit.heals.pop(); } ui.separator(); }
            _ => {}
        }
        let mut on = if let Tool::Layer(i, a) = self.tool { Some((i, a)) } else { None };
        let was = on;
        let want = section(ui, "Layers", true, |ui| layers_ui::panel(ui, &mut self.edit, &mut on, &mut self.brush)).flatten();
        if on != was { self.tool = on.map_or(Tool::None, |(i, a)| Tool::Layer(i, a)); }
        let go = section(ui, "Other programs", false, |ui| layers_ui::programs(ui, &mut self.programs, &mut self.new_program, false)).flatten().map(Want::Run);
        match want.or(go) {
            Some(Want::PickImage) => if let Some(f) = rfd::FileDialog::new().add_filter("Pictures", &["png", "jpg", "jpeg", "webp", "tif", "tiff", "bmp"]).pick_file() { let _ = self.tx.send(Msg::Tool(f.file_stem().unwrap_or_default().to_string_lossy().into(), Ok(f))); },
            Some(Want::Run(t)) if !self.saving => self.run_program(t),
            _ => {}
        }
        if !self.edit.look.is_empty() { slider32(ui, "Look strength", &mut self.edit.look_amt, 0.0, 150.0, 100.0); ui.separator(); }
        let a = &mut self.edit.adj;
        section(ui, "Light", true, |ui| light(ui, a));
        section(ui, "Colour", true, |ui| colour(ui, a));
        section(ui, "Curve", false, |ui| curve_ui(ui, &mut a.curve, self.bars.as_deref()));
        let band = &mut self.band;
        section(ui, "Colour mixer", false, |ui| {
            ui.horizontal(|ui| for (i, c) in [(200, 60, 60), (214, 130, 60), (210, 196, 70), (80, 170, 80), (70, 180, 180), (70, 110, 210), (130, 90, 200), (200, 80, 160)].iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(26.0, 22.0), Sense::click());
                ui.painter().circle_filled(r.center(), 8.0, Color32::from_rgb(c.0, c.1, c.2));
                if *band == i { ui.painter().circle_stroke(r.center(), 10.5, Stroke::new(1.5, TEXT)); }
                if resp.on_hover_text(tr(BANDS[i])).clicked() { *band = i; }
            });
            for (j, n) in ["Hue", "Saturation", "Lightness"].iter().enumerate() { ui.horizontal(|ui| slider32(ui, n, &mut a.bands[*band][j], -100.0, 100.0, 0.0)); }
        });
        section(ui, "Split toning", false, |ui| for (n, v, hi, d) in [("Shadow colour", &mut a.shadow_hue, 360.0, 220.0), ("Shadow amount", &mut a.shadow_amt, 100.0, 0.0), ("Highlight colour", &mut a.high_hue, 360.0, 50.0), ("Highlight amount", &mut a.high_amt, 100.0, 0.0)] { ui.horizontal(|ui| slider32(ui, n, v, 0.0, hi, d)); });
        section(ui, "Detail", true, |ui| for (n, v, lo) in [("Clarity", &mut a.clarity, -100.0), ("Sharpen", &mut a.sharpen, 0.0), ("Noise reduction", &mut a.denoise, 0.0)] { ui.horizontal(|ui| slider32(ui, n, v, lo, 100.0, 0.0)); });
        section(ui, "Effects", true, |ui| for (n, v, lo) in [("Vignette", &mut a.vignette, -100.0), ("Grain", &mut a.grain, 0.0), ("Faded blacks", &mut a.fade, 0.0)] { ui.horizontal(|ui| slider32(ui, n, v, lo, 100.0, 0.0)); });
        section(ui, "Masks", true, |ui| self.masks_ui(ui));
        ui.add_space(20.0);
    }
    fn masks_ui(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| for (k, n) in [(MaskKind::Radial, "Circle mask"), (MaskKind::Linear, "Gradient mask")] {
            if ui.button(tr(n)).clicked() {
                let b = if k == MaskKind::Radial { [0.2, 0.25] } else { [0.5, 0.6] };
                self.edit.masks.push(Mask { a: if k == MaskKind::Radial { [0.5, 0.5] } else { [0.5, 0.05] }, b, kind: k, feather: 60.0, invert: false, adj: Adj { exposure: 0.5, ..Default::default() } });
                self.tool = Tool::Mask(self.edit.masks.len() - 1); self.zoom = 1.0;
            }
        });
        let mut gone = None;
        for i in 0..self.edit.masks.len() {
            let on = self.tool == Tool::Mask(i);
            let name = if self.edit.masks[i].kind == MaskKind::Radial { "Circle mask" } else { "Gradient mask" };
            ui.horizontal(|ui| { if ui.selectable_label(on, format!("{} {}", tr(name), i + 1)).clicked() { self.tool = if on { Tool::None } else { Tool::Mask(i) }; } if ui.button(tr("Delete")).clicked() { gone = Some(i); } });
            if on {
                let m = &mut self.edit.masks[i];
                ui.push_id(("mask", i), |ui| { ui.horizontal(|ui| slider32(ui, "Feather", &mut m.feather, 0.0, 100.0, 60.0)); ui.checkbox(&mut m.invert, tr("Invert")); light(ui, &mut m.adj); colour(ui, &mut m.adj); });
            }
        }
        if let Some(i) = gone { self.edit.masks.remove(i); self.tool = Tool::None; }
    }
    fn crop_ui(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| slider32(ui, "Straighten", &mut self.edit.angle, -45.0, 45.0, 0.0));
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("Turn left")).clicked() { self.edit.rot90 = (self.edit.rot90 + 3) % 4; self.edit.crop = [0.0, 0.0, 1.0, 1.0]; }
            if ui.button(tr("Turn right")).clicked() { self.edit.rot90 = (self.edit.rot90 + 1) % 4; self.edit.crop = [0.0, 0.0, 1.0, 1.0]; }
            ui.toggle_value(&mut self.edit.flip_h, tr("Horizontal")); ui.toggle_value(&mut self.edit.flip_v, tr("Vertical"));
        });
        let mut pick = None;
        ui.horizontal_wrapped(|ui| for (i, s) in SHAPES.iter().enumerate() { if ui.selectable_label(self.aspect == i, tr(s.0)).clicked() { self.aspect = i; pick = Some(i); } });
        if pick.is_some() { if let Some(r) = self.ratio() { let c = if r > 1.0 { [0.0, 0.5 - 0.5 / r, 1.0, 0.5 + 0.5 / r] } else { [0.5 - 0.5 * r, 0.0, 0.5 + 0.5 * r, 1.0] }; self.edit.crop = c; } }
        if ui.button(tr("Done")).clicked() { self.tool = Tool::None; }
    }
    /// The chosen crop shape as width over height in frame units, where the whole frame is 1 by 1.
    fn ratio(&self) -> Option<f32> {
        let (_, r) = SHAPES[self.aspect];
        if r == 0.0 { return None; }
        let (w, h) = photo::out_size(self.photo.as_ref()?, &Edit { crop: [0.0, 0.0, 1.0, 1.0], ..self.edit.clone() });
        Some(if r < 0.0 { 1.0 } else { r * h as f32 / w as f32 })
    }

    fn canvas(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(area, Sense::click_and_drag());
        let Some(ph) = self.photo.clone() else {
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| ui.vertical_centered(|ui| {
                ui.add_space(area.height() * 0.38);
                if self.loading { ui.spinner(); ui.label(tr("Loading")); return; }
                ui.heading(RichText::new(tr("Open a photo")).color(TEXT)); ui.label(tr("Drop photos here, or open one. RAW files work too.")); ui.add_space(6.0);
                if ui.add(egui::Button::new(RichText::new(tr("Open")).color(BG).font(semi(14.0))).fill(ACCENT)).clicked() { self.pick(); }
            }));
            return;
        };
        let mut shown = if self.before { Edit { adj: Default::default(), look: String::new(), masks: vec![], heals: vec![], layers: vec![], ..self.edit.clone() } } else { self.edit.clone() };
        if self.tool == Tool::Crop { shown.crop = [0.0, 0.0, 1.0, 1.0]; }
        let (fw, fh) = photo::out_size(&ph, &shown);
        let base = fit(area.shrink(18.0), vec2(fw as f32, fh as f32));
        // zoom around the pointer
        let ptr = resp.hover_pos();
        if let Some(p) = ptr { if self.tool != Tool::Crop {
            let (z, s) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta().y));
            let k = z * (s * 0.004).exp();
            let max = (fw as f32 / base.width() * 4.0).max(4.0);
            let new = (self.zoom * k).clamp(1.0, max);
            if new != self.zoom { let at = |z: f32, c: f32, o: f32, l: f32| (o / l) / z + c; for (i, (o, l)) in [(p.x - base.center().x, base.width()), (p.y - base.center().y, base.height())].into_iter().enumerate() { let u = at(self.zoom, self.centre[i], o, l); self.centre[i] = u - (o / l) / new; } self.zoom = new; }
        } }
        if resp.double_clicked() && self.tool == Tool::None { self.zoom = if self.zoom > 1.01 { 1.0 } else { (fw as f32 / (base.width() * ui.ctx().pixels_per_point())).max(1.5) }; }
        let full = Rect::from_center_size(base.center(), base.size() * self.zoom).translate(vec2((0.5 - self.centre[0]) * base.width() * self.zoom, (0.5 - self.centre[1]) * base.height() * self.zoom));
        let vis = full.intersect(area);
        for i in 0..2 { let (f, a) = ([full.width(), full.height()][i], [area.width(), area.height()][i]); let m = if f > a { a / f / 2.0 } else { 0.5 }; self.centre[i] = self.centre[i].clamp(m, 1.0 - m); }
        let view = if self.zoom <= 1.001 { [0.0, 0.0, 1.0, 1.0] } else { [(vis.left() - full.left()) / full.width(), (vis.top() - full.top()) / full.height(), (vis.right() - full.left()) / full.width(), (vis.bottom() - full.top()) / full.height()] };
        let ppp = ui.ctx().pixels_per_point();
        // half size while a slider moves, full size once it stops
        let k = if ui.input(|i| i.pointer.any_down()) { 0.5 } else { 1.0 } * ppp;
        let (w, h) = (((vis.width() * k) as usize).clamp(1, 2600), ((vis.height() * k) as usize).clamp(1, 2600));
        let want = (shown.clone(), view, w, h);
        if self.asked.as_ref() != Some(&want) { self.jobs.put(Job { photo: ph.clone(), edit: shown.clone(), view, w, h }); self.asked = Some(want); }
        if let Some((v, t)) = &self.shown { let r = Rect::from_min_max(pos2(full.left() + v[0] * full.width(), full.top() + v[1] * full.height()), pos2(full.left() + v[2] * full.width(), full.top() + v[3] * full.height())); ui.painter().with_clip_rect(area).image(t.id(), r, FULL, Color32::WHITE); } else { ui.put(Rect::from_center_size(area.center(), vec2(24.0, 24.0)), egui::Spinner::new()); }
        self.tools(ui, &resp, &ph, &shown, full);
    }
    fn tools(&mut self, ui: &mut Ui, resp: &egui::Response, ph: &Photo, shown: &Edit, full: Rect) {
        let p = ui.painter().clone();
        let to = |f: [f32; 2]| pos2(full.left() + f[0] * full.width(), full.top() + f[1] * full.height());
        let from = |q: egui::Pos2| [(q.x - full.left()) / full.width(), (q.y - full.top()) / full.height()];
        let at = |uv: [f32; 2]| to(photo::frame_uv(ph, shown, uv));
        let src = |q: egui::Pos2| { let f = from(q); photo::src_uv(ph, shown, f[0], f[1]) };
        let long = full.width().max(full.height());
        let start = ui.input(|i| i.pointer.press_origin());
        let near = |a: egui::Pos2, r: f32| start.is_some_and(|s| s.distance(a) < r);
        if resp.drag_started() {
            self.drag = Some(Grab::Pan);
            match self.tool {
                Tool::Crop => { let c = self.edit.crop; let (x0, y0, x1, y1) = (to([c[0], c[1]]), c, to([c[2], c[3]]), 0); let _ = (y0, y1); let s = start.unwrap_or_default(); let mut e = 0; if (s.x - x0.x).abs() < 14.0 { e |= 1; } if (s.y - x0.y).abs() < 14.0 { e |= 2; } if (s.x - x1.x).abs() < 14.0 { e |= 4; } if (s.y - x1.y).abs() < 14.0 { e |= 8; } self.drag = Some(Grab::Crop(e, c, from(s))); }
                Tool::Heal => { for (i, h) in self.edit.heals.iter().enumerate() { if near(at(h.from), (h.r * long).max(12.0)) { self.drag = Some(Grab::HealFrom(i)); } } }
                Tool::Mask(i) => if let Some(m) = self.edit.masks.get(i) { let b = mask_b(m); if near(at(b), 16.0) { self.drag = Some(Grab::MaskB(i)); } else if near(at(m.a), 22.0) { self.drag = Some(Grab::MaskA(i)); } },
                Tool::Layer(i, act) => { let s = src(start.unwrap_or_default()); self.drag = Some(if act == Act::Move { Grab::Layer(s) } else { self.stroke(i, act, s, long); Grab::Stroke }); }
                Tool::None => {}
            }
        }
        if resp.clicked() { if let (Tool::Layer(i, act), Some(q)) = (self.tool, resp.interact_pointer_pos()) { if act != Act::Move { self.stroke(i, act, src(q), long); } } }
        if resp.dragged() { if let (Some(g), Some(q)) = (self.drag, resp.interact_pointer_pos()) { match g {
            Grab::Pan => { let d = resp.drag_delta(); if self.zoom > 1.0 { self.centre[0] -= d.x / full.width(); self.centre[1] -= d.y / full.height(); } }
            Grab::Layer(last) => if let Tool::Layer(i, _) = self.tool { let n = src(q); if let Some(l) = self.edit.layers.get_mut(i) { l.at[0] += n[0] - last[0]; l.at[1] += n[1] - last[1]; } self.drag = Some(Grab::Layer(n)); },
            Grab::Stroke => if let Tool::Layer(i, act) = self.tool { let n = src(q); if let Some(s) = self.edit.layers.get_mut(i).and_then(|l| if matches!(act, Act::Hide | Act::Reveal) { l.mask.last_mut() } else if let LayerKind::Paint { strokes } = &mut l.kind { strokes.last_mut() } else { None }) { if s.pts.last().is_none_or(|p| at(*p).distance(q) > 2.0) { s.pts.push(n); } } },
            Grab::Crop(e, c, s) => self.edit.crop = drag_crop(e, c, s, from(q), self.ratio()),
            Grab::HealFrom(i) => if let Some(h) = self.edit.heals.get_mut(i) { h.from = src(q).map(|v| v.clamp(0.0, 1.0)); },
            Grab::MaskA(i) => if let Some(m) = self.edit.masks.get_mut(i) { let n = src(q); if m.kind == MaskKind::Linear { for k in 0..2 { m.b[k] += n[k] - m.a[k]; } } m.a = n; },
            Grab::MaskB(i) => if let Some(m) = self.edit.masks.get_mut(i) { let n = src(q); m.b = if m.kind == MaskKind::Radial { [(n[0] - m.a[0]).abs().max(0.01) * std::f32::consts::SQRT_2, (n[1] - m.a[1]).abs().max(0.01) * std::f32::consts::SQRT_2] } else { n }; },
        } } }
        if resp.drag_stopped() { self.drag = None; }
        let line = Stroke::new(1.5, TEXT);
        match self.tool {
            Tool::Crop => {
                let c = self.edit.crop; let r = Rect::from_min_max(to([c[0], c[1]]), to([c[2], c[3]]));
                let dim = Color32::from_black_alpha(150);
                for q in [Rect::from_min_max(full.min, pos2(full.right(), r.top())), Rect::from_min_max(pos2(full.left(), r.bottom()), full.max), Rect::from_min_max(pos2(full.left(), r.top()), pos2(r.left(), r.bottom())), Rect::from_min_max(pos2(r.right(), r.top()), pos2(full.right(), r.bottom()))] { p.rect_filled(q, 0.0, dim); }
                for i in 1..3 { let k = i as f32 / 3.0; let s = Stroke::new(1.0, Color32::from_white_alpha(70)); p.line_segment([pos2(r.left() + k * r.width(), r.top()), pos2(r.left() + k * r.width(), r.bottom())], s); p.line_segment([pos2(r.left(), r.top() + k * r.height()), pos2(r.right(), r.top() + k * r.height())], s); }
                p.rect_stroke(r, 0.0, line, StrokeKind::Inside);
                for q in [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()] { p.rect_filled(Rect::from_center_size(q, vec2(11.0, 11.0)), 2.0, TEXT); }
            }
            Tool::Heal => {
                for h in &self.edit.heals { let (a, b, r) = (at(h.at), at(h.from), h.r * long); p.line_segment([a, b], Stroke::new(1.0, Color32::from_white_alpha(120))); p.circle_stroke(a, r, line); p.circle_stroke(b, r, Stroke::new(1.5, Color32::from_white_alpha(130))); }
                if let Some(q) = resp.hover_pos() { p.circle_stroke(q, self.spot * long, Stroke::new(1.0, ACCENT)); }
                if resp.clicked() { if let Some(q) = resp.interact_pointer_pos() { let a = src(q); let d = self.spot * 2.6; let x = if a[0] + d < 0.97 { a[0] + d } else { a[0] - d }; self.edit.heals.push(Heal { at: a, from: [x, a[1]], r: self.spot }); } }
            }
            Tool::Mask(i) => if let Some(m) = self.edit.masks.get(i) {
                let (a, b) = (at(m.a), at(mask_b(m)));
                if m.kind == MaskKind::Radial { let pts: Vec<_> = (0..=72).map(|k| { let (s, c) = (k as f32 / 72.0 * std::f32::consts::TAU).sin_cos(); at([m.a[0] + c * m.b[0], m.a[1] + s * m.b[1]]) }).collect(); p.add(egui::Shape::line(pts, line)); }
                else { let d = (b - a).rot90() * 20.0; for q in [a, b] { p.with_clip_rect(full).line_segment([q - d, q + d], line); } p.line_segment([a, b], Stroke::new(1.0, Color32::from_white_alpha(120))); }
                p.circle_filled(a, 6.0, ACCENT); p.circle_filled(b, 6.0, TEXT);
            },
            Tool::Layer(i, act) => if let Some(l) = self.edit.layers.get(i) {
                if act == Act::Move { let a = at(l.at); p.circle_filled(a, 6.0, ACCENT); p.circle_stroke(a, 6.0, Stroke::new(1.5, BG)); }
                else if let Some(q) = resp.hover_pos() { p.circle_stroke(q, self.brush.size, Stroke::new(1.0, TEXT)); p.circle_stroke(q, self.brush.size + 1.0, Stroke::new(1.0, Color32::from_black_alpha(160))); }
            },
            Tool::None => {}
        }
    }
    /// Start a brush stroke. The brush keeps its size on screen, so zooming in paints finer.
    fn stroke(&mut self, i: usize, act: Act, at: [f32; 2], long: f32) {
        let crop = if self.edit.crop == [0.0, 0.0, 1.0, 1.0] { 1.0 } else { self.photo.as_ref().map_or(1.0, |p| { let (w, h) = photo::out_size(p, &self.edit); w.max(h) as f32 / p.levels[0].w.max(p.levels[0].h) as f32 }) };
        let s = Paint { pts: vec![at], r: self.brush.size / long * crop, soft: self.brush.soft / 100.0, color: self.brush.color, erase: matches!(act, Act::Erase | Act::Hide) };
        let Some(l) = self.edit.layers.get_mut(i) else { return };
        if matches!(act, Act::Hide | Act::Reveal) { l.mask.push(s); } else if let LayerKind::Paint { strokes } = &mut l.kind { strokes.push(s); }
    }
}
impl Drop for PhotoTab { fn drop(&mut self) { self.jobs.close(); } }
fn mask_b(m: &Mask) -> [f32; 2] { if m.kind == MaskKind::Radial { [m.a[0] + m.b[0] * std::f32::consts::FRAC_1_SQRT_2, m.a[1] + m.b[1] * std::f32::consts::FRAC_1_SQRT_2] } else { m.b } }

/// `edge` has bits for left, top, right and bottom; 0 moves the whole box.
fn drag_crop(edge: usize, c: [f32; 4], s: [f32; 2], q: [f32; 2], ratio: Option<f32>) -> [f32; 4] {
    let (dx, dy) = (q[0] - s[0], q[1] - s[1]);
    let mut n = c;
    if edge == 0 { let x = dx.clamp(-c[0], 1.0 - c[2]); let y = dy.clamp(-c[1], 1.0 - c[3]); return [c[0] + x, c[1] + y, c[2] + x, c[3] + y]; }
    const MIN: f32 = 0.03;
    if edge & 1 != 0 { n[0] = (c[0] + dx).clamp(0.0, c[2] - MIN); } if edge & 4 != 0 { n[2] = (c[2] + dx).clamp(c[0] + MIN, 1.0); }
    if edge & 2 != 0 { n[1] = (c[1] + dy).clamp(0.0, c[3] - MIN); } if edge & 8 != 0 { n[3] = (c[3] + dy).clamp(c[1] + MIN, 1.0); }
    if let Some(r) = ratio {
        let (mut w, mut h) = (n[2] - n[0], n[3] - n[1]);
        if edge & 5 == 0 { w = h * r; } else { h = w / r; }
        let (room_w, room_h) = (if edge & 1 != 0 { n[2] } else { 1.0 - n[0] }, if edge & 2 != 0 { n[3] } else { 1.0 - n[1] });
        let k = (room_w / w).min(room_h / h).min(1.0); w *= k; h *= k;
        if edge & 1 != 0 { n[0] = n[2] - w; } else { n[2] = n[0] + w; }
        if edge & 2 != 0 { n[1] = n[3] - h; } else { n[3] = n[1] + h; }
    }
    n
}
pub fn light(ui: &mut Ui, a: &mut Adj) {
    ui.horizontal(|ui| slider32(ui, "Exposure", &mut a.exposure, -4.0, 4.0, 0.0));
    for (n, v) in [("Contrast", &mut a.contrast), ("Highlights", &mut a.highlights), ("Shadows", &mut a.shadows), ("Whites", &mut a.whites), ("Blacks", &mut a.blacks)] { ui.horizontal(|ui| slider32(ui, n, v, -100.0, 100.0, 0.0)); }
}
pub fn colour(ui: &mut Ui, a: &mut Adj) {
    for (n, v) in [("Temperature", &mut a.temp), ("Tint", &mut a.tint), ("Vibrance", &mut a.vibrance), ("Saturation", &mut a.saturation)] { ui.horizontal(|ui| slider32(ui, n, v, -100.0, 100.0, 0.0)); }
    ui.checkbox(&mut a.bw, tr("Black and white"));
}
pub fn look_card(ui: &mut Ui, name: &str, tex: Option<&TextureHandle>, on: bool, w: f32) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(w, w * 0.64 + 18.0), Sense::click());
    let pic = Rect::from_min_size(r.min, vec2(w, w * 0.64));
    ui.painter().rect_filled(pic, 4.0, RAISED);
    if let Some(t) = tex { // fill the card, cutting off what does not fit
        let s = t.resolution_vec2(); let (a, b) = (s.x / s.y, pic.width() / pic.height());
        let uv = if a > b { Rect::from_center_size(pos2(0.5, 0.5), vec2(b / a, 1.0)) } else { Rect::from_center_size(pos2(0.5, 0.5), vec2(1.0, a / b)) };
        ui.painter().add(egui::epaint::RectShape::filled(pic, 4.0, Color32::WHITE).with_texture(t.id(), uv));
    }
    if on { outline(ui, pic, ACCENT); }
    ui.painter().with_clip_rect(r).text(pos2(r.left() + 1.0, r.bottom()), Align2::LEFT_BOTTOM, name, FontId::proportional(11.0), if on || resp.hovered() { TEXT } else { DIM });
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    resp.clicked()
}
fn histogram_ui(ui: &mut Ui, h: &Hist) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::hover());
    ui.painter().rect_filled(r, 4.0, BG);
    bars(ui, r, h, 110);
}
fn bars(ui: &Ui, r: Rect, h: &Hist, alpha: u8) {
    let max = h.iter().flat_map(|c| c[2..254].iter()).copied().max().unwrap_or(1).max(1) as f32;
    for (c, col) in h.iter().zip([(230, 70, 70), (80, 200, 90), (80, 120, 240)]) {
        let mut m = egui::Mesh::default();
        let col = Color32::from_rgba_unmultiplied(col.0, col.1, col.2, alpha);
        for i in 0..128 { let v = (c[i * 2] + c[i * 2 + 1]) as f32 / 2.0; let x = r.left() + i as f32 / 127.0 * r.width(); let y = r.bottom() - (v / max).min(1.0).sqrt() * (r.height() - 4.0); let k = m.vertices.len() as u32; m.colored_vertex(pos2(x, y), col); m.colored_vertex(pos2(x, r.bottom()), col); if i > 0 { m.add_triangle(k - 2, k - 1, k); m.add_triangle(k - 1, k, k + 1); } }
        ui.painter().add(egui::Shape::mesh(m));
    }
}
fn curve_ui(ui: &mut Ui, c: &mut Vec<[f32; 2]>, h: Option<&Hist>) {
    let side = ui.available_width().min(270.0);
    let (r, resp) = ui.allocate_exact_size(vec2(side, side * 0.8), Sense::click_and_drag());
    ui.painter().rect_filled(r, 4.0, BG);
    if let Some(h) = h { bars(ui, r, h, 40); }
    let to = |p: [f32; 2]| pos2(r.left() + p[0] * r.width(), r.bottom() - p[1] * r.height());
    let id = resp.id.with("pt");
    if let Some(q) = resp.interact_pointer_pos() {
        let v = [((q.x - r.left()) / r.width()).clamp(0.0, 1.0), ((r.bottom() - q.y) / r.height()).clamp(0.0, 1.0)];
        if resp.drag_started() || resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.any_pressed()) {
            if c.is_empty() { *c = vec![[0.0, 0.0], [1.0, 1.0]]; }
            let i = c.iter().position(|p| to(*p).distance(q) < 14.0).unwrap_or_else(|| { let i = c.iter().position(|p| p[0] > v[0]).unwrap_or(c.len()); c.insert(i, v); i });
            ui.data_mut(|d| d.insert_temp(id, i));
        }
        if let Some(i) = ui.data(|d| d.get_temp::<usize>(id)).filter(|i| *i < c.len()) { if resp.dragged() { let lo = if i > 0 { c[i - 1][0] + 0.01 } else { 0.0 }; let hi = if i + 1 < c.len() { c[i + 1][0] - 0.01 } else { 1.0 }; c[i] = [v[0].clamp(lo, hi.max(lo)), v[1]]; } }
    }
    if resp.double_clicked() { if let Some(q) = resp.interact_pointer_pos() { if c.len() > 2 { c.retain(|p| to(*p).distance(q) > 14.0); } if c.len() < 2 { c.clear(); } } }
    let pts = if c.is_empty() { vec![[0.0, 0.0], [1.0, 1.0]] } else { c.clone() };
    ui.painter().add(egui::Shape::line((0..=64).map(|i| { let x = i as f32 / 64.0; to([x, crate::grade::curve_at(&pts, x).clamp(0.0, 1.0)]) }).collect(), Stroke::new(1.5, TEXT)));
    for p in &pts { ui.painter().circle_filled(to(*p), 4.0, ACCENT); }
    if ui.button(tr("Reset")).clicked() { c.clear(); }
}
pub const FULL: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };
