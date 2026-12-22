//! The window: theme, the Photo and Video tabs, and what passes between them.
pub mod layers_ui;
pub mod photo_tab;
pub mod timeline;
pub mod video_tab;
mod sound;

use crate::i18n::{mongolian, set_mongolian, tr};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use std::sync::{Arc, Condvar, Mutex};

pub const ACCENT: Color32 = Color32::from_rgb(224, 178, 90);
pub const BG: Color32 = Color32::from_rgb(12, 12, 12);
pub const PANEL: Color32 = Color32::from_rgb(21, 21, 21);
pub const RAISED: Color32 = Color32::from_rgb(34, 34, 34);
pub const TEXT: Color32 = Color32::from_rgb(236, 236, 236);
pub const DIM: Color32 = Color32::from_rgb(158, 158, 158);

/// Holds only the newest request, so a slow worker never falls behind the sliders.
pub struct Latest<T>(Arc<(Mutex<(Option<T>, bool)>, Condvar)>);
impl<T> Clone for Latest<T> { fn clone(&self) -> Self { Latest(self.0.clone()) } }
impl<T> Default for Latest<T> { fn default() -> Self { Latest(Arc::new((Mutex::new((None, false)), Condvar::new()))) } }
impl<T> Latest<T> {
    pub fn put(&self, v: T) { if let Ok(mut g) = self.0.0.lock() { g.0 = Some(v); self.0.1.notify_one(); } }
    pub fn close(&self) { if let Ok(mut g) = self.0.0.lock() { g.1 = true; self.0.1.notify_all(); } }
    /// Waits for work. None once closed.
    pub fn take(&self) -> Option<T> {
        let mut g = self.0.0.lock().ok()?;
        loop { if g.1 { return None; } if let Some(v) = g.0.take() { return Some(v); } g = self.0.1.wait(g).ok()?; }
    }
}

/// Undo by snapshot: call `settle` each frame, and it records a step once the mouse is let go.
pub struct History<T> { past: Vec<T>, future: Vec<T>, last: T }
impl<T: Clone + PartialEq> History<T> {
    pub fn new(v: &T) -> Self { History { past: vec![], future: vec![], last: v.clone() } }
    /// True when something changed.
    pub fn settle(&mut self, now: &T, busy: bool) -> bool {
        if busy || *now == self.last { return false; }
        self.past.push(std::mem::replace(&mut self.last, now.clone()));
        if self.past.len() > 200 { self.past.remove(0); }
        self.future.clear();
        true
    }
    pub fn undo(&mut self, now: &mut T) -> bool { let Some(p) = self.past.pop() else { return false }; self.future.push(std::mem::replace(&mut self.last, p.clone())); *now = p; true }
    pub fn redo(&mut self, now: &mut T) -> bool { let Some(p) = self.future.pop() else { return false }; self.past.push(std::mem::replace(&mut self.last, p.clone())); *now = p; true }
    pub fn can(&self) -> (bool, bool) { (!self.past.is_empty(), !self.future.is_empty()) }
}

/// What one tab asks of the rest of the app.
pub enum Ask { Toast(String), OpenPhoto(std::path::PathBuf), StillToVideo(std::path::PathBuf), GradeToVideo(Box<crate::grade::Adj>) }

#[derive(Clone, Copy, PartialEq)]
pub enum Tab { Photo, Video }
pub struct App { pub tab: Tab, pub photo: photo_tab::PhotoTab, pub video: video_tab::VideoTab, toast: Option<(String, f64)>, logo: egui::TextureHandle }

impl App {
    pub fn new(ctx: &egui::Context) -> App {
        theme(ctx);
        set_mongolian(std::fs::read_to_string(crate::store::dir().join("language")).is_ok_and(|s| s.trim() == "mn"));
        let logo = image::load_from_memory(include_bytes!("../../assets/icon.png")).map(|i| i.to_rgba8()).unwrap_or_default();
        let logo = ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([logo.width() as usize, logo.height() as usize], &logo), Default::default());
        App { tab: Tab::Video, photo: photo_tab::PhotoTab::new(ctx), video: video_tab::VideoTab::new(ctx), toast: None, logo }
    }
    pub fn toast(&mut self, ctx: &egui::Context, s: impl Into<String>) { self.toast = Some((s.into(), ctx.input(|i| i.time) + 4.0)); }
    pub fn open(&mut self, paths: Vec<std::path::PathBuf>) {
        let photo = self.tab == Tab::Photo;
        let (raw, rest): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| crate::photo::is_raw(p) || (photo && crate::photo::EXTS.contains(&ext(p).as_str())));
        if !raw.is_empty() { self.tab = Tab::Photo; self.photo.open(raw); }
        if !rest.is_empty() { self.tab = Tab::Video; self.video.open(rest); }
    }
}
pub fn ext(p: &std::path::Path) -> String { p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default() }

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| Some(f.path().to_path_buf())).collect());
        if !dropped.is_empty() { self.open(dropped); }
        egui::Panel::top("top").exact_size(42.0).frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::symmetric(10, 0))).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.add(egui::Image::new((self.logo.id(), vec2(30.0, 24.0))).uv(Rect::from_min_max(pos2(0.22, 0.28), pos2(0.78, 0.74))));
                ui.add_space(4.0);
                for (t, n) in [(Tab::Photo, "Photo"), (Tab::Video, "Video")] { if ui.selectable_label(self.tab == t, tr(n)).clicked() { self.tab = t; } }
                ui.add_space(10.0);
                match self.tab { Tab::Photo => self.photo.toolbar(ui), Tab::Video => self.video.toolbar(ui) }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    match self.tab { Tab::Photo => self.photo.toolbar_right(ui), Tab::Video => self.video.toolbar_right(ui) }
                    if ui.button(if mongolian() { "English" } else { "Монгол" }).clicked() {
                        set_mongolian(!mongolian());
                        let _ = std::fs::write(crate::store::dir().join("language"), if mongolian() { "mn" } else { "en" });
                    }
                });
            });
        });
        match self.tab { Tab::Photo => { self.video.pause(); self.photo.ui(ui) } Tab::Video => self.video.ui(ui) }
        let asks: Vec<Ask> = self.photo.asks.drain(..).chain(self.video.asks.drain(..)).collect();
        for a in asks {
            match a {
                Ask::Toast(s) => self.toast(&ctx, s),
                Ask::OpenPhoto(p) => { self.tab = Tab::Photo; self.photo.open(vec![p]); }
                Ask::StillToVideo(p) => { self.tab = Tab::Video; self.video.open(vec![p]); }
                Ask::GradeToVideo(g) => { let ok = self.video.set_grade(*g); self.toast(&ctx, tr(if ok { "Colours copied to the selected clip" } else { "Select a clip in Video first" })); }
            }
        }
        if let Some((s, until)) = &self.toast {
            let left = until - ctx.input(|i| i.time);
            if left <= 0.0 { self.toast = None; } else {
                egui::Area::new(egui::Id::unique("toast")).anchor(Align2::CENTER_TOP, vec2(0.0, 54.0)).order(egui::Order::Foreground).interactable(false).show(&ctx, |ui| {
                    egui::Frame::new().fill(TEXT).corner_radius(6).inner_margin(egui::Margin::symmetric(14, 8)).show(ui, |ui| ui.label(RichText::new(s).color(BG)));
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
    }
    fn on_exit(&mut self) { self.photo.save_edit(); self.video.on_exit(); }
}

pub fn semi(size: f32) -> FontId { FontId::new(size, FontFamily::Name("semi".into())) }
fn theme(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    f.font_data.insert("inter".into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Inter-Regular.ttf"))));
    f.font_data.insert("semi".into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"))));
    let rest = f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    f.families.insert(FontFamily::Name("semi".into()), std::iter::once("semi".to_string()).chain(rest.clone()).collect());
    f.families.insert(FontFamily::Proportional, std::iter::once("inter".to_string()).chain(rest).collect());
    ctx.set_fonts(f);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        for (_, f) in s.text_styles.iter_mut() { f.size = 13.0; }
        s.text_styles.insert(egui::TextStyle::Heading, semi(20.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(11.0));
        s.spacing.item_spacing = vec2(6.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.spacing.interact_size.y = 22.0;
        s.spacing.window_margin = egui::Margin::same(18);
        s.spacing.slider_rail_height = 3.0;
        let v = &mut s.visuals;
        v.override_text_color = None;
        v.panel_fill = PANEL; v.window_fill = PANEL; v.extreme_bg_color = BG; v.faint_bg_color = RAISED;
        v.selection.bg_fill = Color32::from_rgb(92, 72, 36); v.selection.stroke = Stroke::new(1.0, TEXT);
        v.window_stroke = Stroke::new(1.0, Color32::from_gray(56));
        for (w, bg, fg) in [(&mut v.widgets.noninteractive, PANEL, DIM), (&mut v.widgets.inactive, RAISED, Color32::from_gray(205)), (&mut v.widgets.hovered, Color32::from_gray(48), TEXT), (&mut v.widgets.active, Color32::from_gray(60), TEXT), (&mut v.widgets.open, Color32::from_gray(48), TEXT)] {
            w.bg_fill = bg; w.weak_bg_fill = bg; w.fg_stroke = Stroke::new(1.0, fg); w.bg_stroke = Stroke::NONE; w.corner_radius = CornerRadius::same(5); w.expansion = 0.0;
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_gray(38));
    });
}

/// A labelled slider. Double-click the name to reset it. Returns true when the value changed.
pub fn slider(ui: &mut Ui, label: &str, v: &mut f64, lo: f64, hi: f64, def: f64) -> bool { slider_with(ui, label, v, lo, hi, def, 0.0) }
pub fn slider32(ui: &mut Ui, label: &str, v: &mut f32, lo: f32, hi: f32, def: f32) -> bool {
    let mut d = *v as f64;
    let c = slider(ui, label, &mut d, lo as f64, hi as f64, def as f64);
    if c { *v = d as f32; }
    c
}
/// `spare` leaves room on the right for a keyframe button.
pub fn slider_with(ui: &mut Ui, label: &str, v: &mut f64, lo: f64, hi: f64, def: f64, spare: f32) -> bool { ui.horizontal(|ui| slider_row(ui, label, v, lo, hi, def, spare)).inner }
fn slider_row(ui: &mut Ui, label: &str, v: &mut f64, lo: f64, hi: f64, def: f64, spare: f32) -> bool {
    let before = *v;
    let label_w = 98.0;
    let (lr, r) = ui.allocate_exact_size(vec2(label_w, 20.0), Sense::click());
    ui.painter().with_clip_rect(lr.intersect(ui.clip_rect())).text(lr.left_center(), Align2::LEFT_CENTER, tr(label), FontId::proportional(12.5), if (*v - def).abs() > 1e-6 { TEXT } else { DIM });
    let r = if ui.fonts_mut(|f| f.layout_no_wrap(tr(label).to_string(), FontId::proportional(12.5), TEXT).size().x) > label_w { r.on_hover_text(tr(label)) } else { r };
    if r.double_clicked() { *v = def; }
    let w = (ui.available_width() - 56.0 - spare).max(40.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::click_and_drag());
    let (a, b) = (rect.left() + 6.0, rect.right() - 6.0);
    if resp.double_clicked() { *v = def; }
    else if resp.dragged() || resp.clicked() { if let Some(p) = resp.interact_pointer_pos() { *v = lo + ((p.x - a) / (b - a)).clamp(0.0, 1.0) as f64 * (hi - lo); if hi - lo > 20.0 { *v = v.round(); } } }
    resp.widget_info(|| egui::WidgetInfo::slider(true, *v, label));
    let x = |v: f64| a + ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32 * (b - a);
    let (y, p) = (rect.center().y, ui.painter());
    p.line_segment([pos2(a, y), pos2(b, y)], Stroke::new(2.0, Color32::from_gray(58)));
    p.line_segment([pos2(x(def), y), pos2(x(*v), y)], Stroke::new(2.0, ACCENT));
    p.rect_filled(Rect::from_center_size(pos2(x(*v), y), vec2(8.0, 14.0)), 3.0, if resp.hovered() || resp.dragged() { Color32::WHITE } else { Color32::from_gray(225) });
    ui.spacing_mut().button_padding = vec2(3.0, 1.0);
    ui.spacing_mut().interact_size = vec2(20.0, 20.0);
    ui.add_sized([50.0, 20.0], egui::DragValue::new(v).range(lo..=hi).speed((hi - lo) / 400.0).max_decimals(if hi - lo > 90.0 { 0 } else if hi - lo > 20.0 { 1 } else { 2 }));
    *v != before
}
pub fn section<R>(ui: &mut Ui, title: &str, open: bool, body: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let r = egui::CollapsingHeader::new(RichText::new(tr(title)).font(semi(13.0)).color(TEXT)).id_salt(title).default_open(open).show_unindented(ui, body).body_returned;
    ui.separator();
    r
}
pub fn segmented<T: PartialEq + Clone>(ui: &mut Ui, v: &mut T, options: &[(T, &str)]) -> bool {
    let mut hit = false;
    ui.horizontal_wrapped(|ui| { for (o, n) in options { if ui.selectable_label(v == o, tr(n)).clicked() && v != o { *v = o.clone(); hit = true; } } });
    hit
}
/// Largest rectangle of the given shape that fits, centred.
pub fn fit(area: Rect, size: Vec2) -> Rect {
    let k = (area.width() / size.x.max(1.0)).min(area.height() / size.y.max(1.0));
    Rect::from_center_size(area.center(), size * k)
}
pub fn outline(ui: &Ui, r: Rect, c: Color32) { ui.painter().rect_stroke(r, 4.0, Stroke::new(2.0, c), StrokeKind::Inside); }
