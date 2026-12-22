//! The timeline: draws the tracks and turns drags into edits.
use super::*;
use crate::model::{Clip, EPS, Kind, Project};
use std::collections::HashMap;

const HEAD: f32 = 104.0;
const RULER: f32 = 24.0;
const ROW: f32 = 44.0;
#[derive(Clone)]
enum Drag { Seek, Move { from: Project, id: String, grab: f64 }, Trim { from: Project, id: String, left: bool } }
pub struct Timeline { pub scale: f32, pub scroll: f32, pub snap: bool, drag: Option<Drag>, fitted: bool }
impl Default for Timeline { fn default() -> Self { Timeline { scale: 80.0, scroll: 0.0, snap: true, drag: None, fitted: false } } }
pub struct Media { pub thumbs: Vec<egui::TextureHandle>, pub peaks: Vec<f32> }
pub const PEAKS: f32 = 20.0;

pub fn clock(t: f64, fps: f64) -> String { let f = (t * fps).round() as u64; let r = fps.round().max(1.0) as u64; let s = f / r; format!("{:02}:{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60, f % r) }

impl Timeline {
    pub fn dragging(&self) -> bool { self.drag.as_ref().is_some_and(|d| !matches!(d, Drag::Seek)) }
    pub fn refit(&mut self) { self.fitted = false; }
    /// Returns a new playhead time when the user moved it.
    pub fn ui(&mut self, ui: &mut Ui, p: &mut Project, sel: &mut Vec<String>, now: f64, playing: bool, media: &HashMap<String, Media>) -> Option<f64> {
        let mut seek = None;
        let wide = ui.available_width() - HEAD;
        if !self.fitted && wide > 100.0 { self.scale = ((wide - 60.0) / p.duration().max(8.0) as f32).clamp(2.0, 400.0); self.scroll = 0.0; self.fitted = true; }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let (all, _) = ui.allocate_exact_size(vec2(ui.available_width(), (RULER + ROW * p.tracks.len() as f32 + 12.0).max(ui.available_height())), Sense::hover());
            let lanes = Rect::from_min_max(pos2(all.left() + HEAD, all.top()), all.max);
            let resp = ui.interact(lanes, ui.scope_id().with("lanes"), Sense::click_and_drag());
            if resp.hovered() {
                let (z, s, ctrl) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta(), i.modifiers.shift));
                if z != 1.0 { let x = resp.hover_pos().map_or(0.0, |q| q.x - lanes.left()); let t = (x + self.scroll) / self.scale; self.scale = (self.scale * z).clamp(1.0, 1200.0); self.scroll = t * self.scale - x; }
                self.scroll -= s.x + if ctrl { s.y } else { 0.0 };
            }
            if playing { let x = now as f32 * self.scale - self.scroll; if x > lanes.width() - 40.0 || x < 0.0 { self.scroll = now as f32 * self.scale - 60.0; } }
            self.scroll = self.scroll.clamp(0.0, (p.duration() as f32 * self.scale - lanes.width() * 0.4).max(0.0));
            let (sc, off, x0) = (self.scale, self.scroll, lanes.left());
            let x = |t: f64| x0 + t as f32 * sc - off;
            let t_at = |x: f32| ((x - x0 + off) / sc).max(0.0) as f64;
            let row = |i: usize| all.top() + RULER + ROW * i as f32;
            let clip_rect = |c: &Clip, i: usize| Rect::from_min_max(pos2(x(c.start), row(i) + 2.0), pos2(x(c.end()).max(x(c.start) + 3.0), row(i) + ROW - 2.0));
            let hit = |p: &Project, q: egui::Pos2| p.tracks.iter().enumerate().find_map(|(i, t)| p.clips.iter().filter(|c| c.track == t.id).find(|c| clip_rect(c, i).expand2(vec2(3.0, 0.0)).contains(q)).map(|c| { let r = clip_rect(c, i); let e = 7f32.min(r.width() / 3.0); (c.id.clone(), if t.lock { 3 } else if q.x < r.left() + e { 1 } else if q.x > r.right() - e { 2 } else { 0 }) }));

            // ---- input ----
            if let Some(h) = resp.hover_pos().filter(|h| h.y > all.top() + RULER).and_then(|q| hit(p, q)) { ui.ctx().set_cursor_icon(if h.1 == 1 || h.1 == 2 { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::Grab }); }
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or_default();
            if resp.drag_started() {
                self.drag = Some(match hit(p, origin).filter(|_| origin.y > all.top() + RULER) {
                    Some((id, e @ (1 | 2))) => { *sel = vec![id.clone()]; Drag::Trim { from: p.clone(), id, left: e == 1 } }
                    Some((id, 0)) => { if !sel.contains(&id) { *sel = vec![id.clone()]; } let s = p.clip(&id).map_or(0.0, |c| c.start); Drag::Move { from: p.clone(), id, grab: t_at(origin.x) - s } }
                    _ => Drag::Seek,
                });
            }
            let mut line = None;
            if let (Some(d), Some(q)) = (self.drag.clone(), resp.interact_pointer_pos()) { if resp.dragged() {
                if q.x > lanes.right() - 24.0 { self.scroll += 8.0; ui.ctx().request_repaint(); } else if q.x < lanes.left() + 24.0 && self.scroll > 0.0 { self.scroll -= 8.0; ui.ctx().request_repaint(); }
                let mut stick = |from: &Project, id: &str, t: f64| -> f64 {
                    if !self.snap { return t; }
                    let near = 8.0 / sc as f64;
                    let marks = from.clips.iter().filter(|c| c.id != id).flat_map(|c| [c.start, c.end()]).chain([now, 0.0]).chain(from.markers.iter().copied());
                    match marks.min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs())) { Some(m) if (m - t).abs() < near => { line = Some(m); m } _ => t }
                };
                match d {
                    Drag::Seek => seek = Some(p.q(t_at(q.x))),
                    Drag::Trim { from, id, left } => { let t = stick(&from, &id, t_at(q.x)); *p = from; p.trim(&id, left, t); }
                    Drag::Move { from, id, grab } => {
                        let mut t = (t_at(q.x) - grab).max(0.0);
                        let dur = from.clip(&id).map_or(0.0, |c| c.dur);
                        let (a, b) = (stick(&from, &id, t), stick(&from, &id, t + dur));
                        t = if (a - t).abs() > EPS { a } else { b - dur };
                        *p = from;
                        let kind = p.clip(&id).map(|c| if c.kind == Kind::Audio { "a" } else { "v" });
                        let i = ((q.y - all.top() - RULER) / ROW).floor().clamp(0.0, p.tracks.len() as f32 - 1.0) as usize;
                        let to = p.tracks.get(i).filter(|t| Some(t.kind.as_str()) == kind && !t.lock).map(|t| t.id.clone());
                        let t = p.q(t.max(0.0));
                        if let Some(c) = p.clip_mut(&id) { c.start = t; if let Some(to) = to { c.track = to; } }
                    }
                }
            } }
            if resp.drag_stopped() { if let Some(Drag::Move { from, id, .. }) = self.drag.take() { drop_clip(p, &from, &id); } }
            if resp.clicked() { if let Some(q) = resp.interact_pointer_pos() {
                match hit(p, q).filter(|_| q.y > all.top() + RULER) {
                    Some((id, _)) => { if ui.input(|i| i.modifiers.shift || i.modifiers.command) { if sel.contains(&id) { sel.retain(|s| *s != id); } else { sel.push(id); } } else { *sel = vec![id]; } }
                    None => { if q.y > all.top() + RULER { sel.clear(); } seek = Some(p.q(t_at(q.x))); }
                }
            } }

            // ---- drawing ----
            let g = ui.painter().with_clip_rect(lanes.intersect(ui.clip_rect()));
            g.rect_filled(lanes, 0.0, BG);
            let main = p.main_track();
            for i in 0..=p.tracks.len() { g.line_segment([pos2(lanes.left(), row(i)), pos2(lanes.right(), row(i))], Stroke::new(1.0, Color32::from_gray(28))); }
            for (i, tk) in p.tracks.iter().enumerate() { for c in p.clips.iter().filter(|c| c.track == tk.id) {
                let r = clip_rect(c, i);
                if r.right() < lanes.left() || r.left() > lanes.right() { continue; }
                let col = match c.kind { Kind::Audio => Color32::from_rgb(38, 82, 60), Kind::Text => Color32::from_rgb(98, 72, 40), Kind::Shape => Color32::from_rgb(110, 60, 66), Kind::Adjust => Color32::from_rgb(82, 58, 98), _ => Color32::from_rgb(44, 66, 102) };
                g.rect_filled(r, 4.0, if tk.hide || tk.mute && tk.kind == "a" { col.gamma_multiply(0.45) } else { col });
                let inner = g.with_clip_rect(r.shrink(1.0).intersect(g.clip_rect()));
                if let Some(m) = c.media.as_ref().and_then(|m| media.get(m)) {
                    if c.kind != Kind::Audio && !m.thumbs.is_empty() {
                        let strip = Rect::from_min_max(pos2(r.left(), r.top() + 15.0), r.max);
                        let s = m.thumbs[0].resolution_vec2(); let w = (strip.height() * s.x / s.y).max(8.0);
                        let len = p.media_of(c).map_or(1.0, |m| m.dur.max(0.01));
                        let first = ((lanes.left() - r.left()) / w).floor().max(0.0) as i32; let last = ((r.right().min(lanes.right()) - r.left()) / w).ceil() as i32;
                        for k in first..last { let xx = r.left() + k as f32 * w; let src = c.src + ((xx - r.left() + w / 2.0) / sc) as f64 * c.speed; let n = ((src / len) * m.thumbs.len() as f64) as usize; inner.image(m.thumbs[n.min(m.thumbs.len() - 1)].id(), Rect::from_min_size(pos2(xx, strip.top()), vec2(w, strip.height())), photo_tab::FULL, Color32::from_gray(210)); }
                    }
                    if c.kind == Kind::Audio && !m.peaks.is_empty() {
                        let (a, b) = (r.left().max(lanes.left()), r.right().min(lanes.right())); let mut xx = a;
                        while xx < b { let s = c.src as f32 + (xx - r.left()) / sc * c.speed as f32; let e = s + 2.0 / sc * c.speed as f32; let (i0, i1) = ((s * PEAKS) as usize, (e * PEAKS) as usize); let v = (i0..=i1).filter_map(|i| m.peaks.get(i)).fold(0f32, |m, v| m.max(*v)); let h = (v.min(1.0) * (ROW - 20.0)).max(1.0); inner.line_segment([pos2(xx, r.bottom() - 2.0), pos2(xx, r.bottom() - 2.0 - h)], Stroke::new(1.5, Color32::from_rgb(112, 190, 140))); xx += 2.0; }
                    }
                }
                let name = c.name.clone().or_else(|| c.text.as_ref().map(|t| t.s.replace('\n', " "))).or_else(|| p.media_of(c).map(|m| m.name.clone())).unwrap_or_else(|| tr("Effects").into());
                inner.text(pos2(r.left().max(lanes.left()) + 6.0, r.top() + 2.0), Align2::LEFT_TOP, name, FontId::proportional(10.5), TEXT);
                for (len, left) in [(c.fade_in, true), (c.fade_out, false)] { if len > 0.0 { let w = len as f32 * sc; let e = if left { r.left() } else { r.right() }; let q = if left { e + w } else { e - w }; inner.line_segment([pos2(e, r.bottom()), pos2(q, r.top())], Stroke::new(1.0, Color32::from_white_alpha(150))); } }
                for k in c.kf.values().flatten() { inner.circle_filled(pos2(x(c.start + k.t), r.bottom() - 5.0), 2.5, ACCENT); }
                if let Some((_, d, pre)) = p.trans_of(c) { let q = Rect::from_min_max(pos2(x(c.start - pre), r.bottom() - 15.0), pos2(x(c.start - pre + d), r.bottom() - 2.0)); g.rect_filled(q, 3.0, ACCENT.gamma_multiply(0.85)); }
                if sel.contains(&c.id) { g.rect_stroke(r, 4.0, Stroke::new(2.0, TEXT), StrokeKind::Inside); }
            } }
            // ruler
            let ruler = Rect::from_min_size(lanes.min, vec2(lanes.width(), RULER));
            g.rect_filled(ruler, 0.0, PANEL);
            let step = [0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0, 1800.0].into_iter().find(|s| s * sc > 64.0).unwrap_or(3600.0);
            let mut k = (off / sc / step).floor().max(0.0);
            while x((k * step) as f64) < lanes.right() { let t = (k * step) as f64; g.line_segment([pos2(x(t), ruler.bottom() - 6.0), pos2(x(t), ruler.bottom())], Stroke::new(1.0, Color32::from_gray(80))); let m = (t / 60.0) as u32; let s = t % 60.0; g.text(pos2(x(t) + 4.0, ruler.top() + 4.0), Align2::LEFT_TOP, if step < 1.0 { format!("{m}:{s:04.1}") } else { format!("{m}:{s:02.0}") }, FontId::proportional(10.0), DIM); k += 1.0; }
            for m in &p.markers { g.circle_filled(pos2(x(*m), ruler.bottom() - 5.0), 3.5, ACCENT); }
            if let Some(m) = line { g.line_segment([pos2(x(m), lanes.top()), pos2(x(m), lanes.bottom())], Stroke::new(1.0, ACCENT)); }
            let red = Color32::from_rgb(255, 92, 80); let h = x(now);
            g.line_segment([pos2(h, lanes.top() + 6.0), pos2(h, lanes.bottom())], Stroke::new(1.5, red));
            g.rect_filled(Rect::from_center_size(pos2(h, lanes.top() + 7.0), vec2(11.0, 12.0)), 3.0, red);

            // track names and switches
            let heads = Rect::from_min_max(all.min, pos2(lanes.left(), all.bottom()));
            ui.painter().rect_filled(heads, 0.0, PANEL);
            for i in 0..p.tracks.len() {
                let y = row(i) + ROW / 2.0; let is_main = Some(&p.tracks[i].id) == main.as_ref(); let tk = &mut p.tracks[i];
                ui.painter().text(pos2(heads.left() + 10.0, y), Align2::LEFT_CENTER, &tk.name, semi(12.0), if is_main { ACCENT } else { DIM });
                let b = |k: usize, l: &str, tip: &str, v: &mut bool| { let r = Rect::from_center_size(pos2(heads.right() - 14.0 - 19.0 * k as f32, y), vec2(18.0, 20.0)); let resp = ui.interact(r, ui.scope_id().with((i, l)), Sense::click()); if *v { ui.painter().rect_filled(r, 3.0, Color32::from_gray(64)); } ui.painter().text(r.center(), Align2::CENTER_CENTER, l, FontId::proportional(10.5), if *v { TEXT } else { DIM }); if resp.on_hover_text(tip).clicked() { *v = !*v; } };
                b(0, "L", "Lock", &mut tk.lock);
                if tk.kind == "v" { b(1, "H", "Hide", &mut tk.hide); }
                if !tk.text { b(2, "M", "Mute", &mut tk.mute); }
            }
        });
        seek
    }
}
/// Finish a move: slot into the main track, or make room when the spot is taken.
fn drop_clip(p: &mut Project, from: &Project, id: &str) {
    let Some(c) = p.clip(id).cloned() else { return };
    if p.main_track().as_deref() == Some(&c.track) { p.arrange(id); }
    else if !p.free_at(&c.track, c.start, c.dur, id) { let (kind, text) = (if c.kind == Kind::Audio { "a" } else { "v" }, c.kind == Kind::Text); let n = p.add_track(kind, text); if let Some(c) = p.clip_mut(id) { c.track = n; } }
    if from.clip(id).map(|c| &c.track) == p.main_track().as_ref() { p.pack(); }
}
