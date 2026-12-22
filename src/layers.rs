//! Layers on top of the developed photo: paint, pictures, text, shapes and adjustments, each with
//! its own blend mode, opacity and paintable mask. Positions are in source-photo coordinates, so
//! layers stay put when the crop changes.
use crate::grade::{Adj, LIN8, LUMA, Prep};
use crate::media::Frame;
use crate::model::{Text, hex};
use crate::photo::{Edit, Photo, frame_uv};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    pub pts: Vec<[f32; 2]>,
    /// Radius as a part of the photo's long edge.
    pub r: f32,
    /// 0 is a hard edge, 1 fades from the middle.
    pub soft: f32,
    pub color: [u8; 3],
    /// Rubs out paint. In a mask, hides the layer.
    pub erase: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum LayerKind {
    Paint { strokes: Vec<Stroke> },
    /// `rev` goes up when another program saves the file, so the picture is read again.
    Image { path: String, #[serde(default)] rev: u64 },
    Text { text: Text },
    /// `w` and `h` are parts of the photo's long edge.
    Shape { shape: String, w: f32, h: f32, color: String },
    Adjust { adj: Box<Adj> },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layer { pub name: String, pub kind: LayerKind, pub hide: bool, pub opacity: f32, pub blend: String, pub at: [f32; 2], pub scale: f32, pub rot: f32, pub mask: Vec<Stroke> }
impl Default for Layer { fn default() -> Self { Layer { name: String::new(), kind: LayerKind::Paint { strokes: vec![] }, hide: false, opacity: 100.0, blend: "normal".into(), at: [0.5; 2], scale: 100.0, rot: 0.0, mask: vec![] } } }
pub const SHAPES: [&str; 5] = ["rect", "ellipse", "triangle", "star", "line"];

/// How far inside a shape a point is, in the units of `w` and `h` (half sizes). Below 0 is outside.
pub fn shape_dist(kind: &str, x: f32, y: f32, w: f32, h: f32) -> f32 {
    let poly = |p: &[[f32; 2]]| { // signed distance to a polygon
        let (mut d, mut s) = (f32::MAX, 1.0f32);
        for i in 0..p.len() {
            let (a, b) = (p[i], p[(i + p.len() - 1) % p.len()]);
            let (ex, ey, wx, wy) = (b[0] - a[0], b[1] - a[1], x - a[0], y - a[1]);
            let t = ((wx * ex + wy * ey) / (ex * ex + ey * ey).max(1e-9)).clamp(0.0, 1.0);
            d = d.min((wx - ex * t).hypot(wy - ey * t));
            let c = [y >= a[1], y < b[1], ex * wy > ey * wx];
            if c == [true; 3] || c == [false; 3] { s = -s; }
        }
        -s * d
    };
    match kind {
        "ellipse" => { let k = (x / w).hypot(y / h); let g = (x / (w * w)).hypot(y / (h * h)).max(1e-9); if k < 1e-6 { w.min(h) } else { k * (1.0 - k) / g } }
        "triangle" => poly(&[[0.0, -h], [w, h], [-w, h]]),
        "star" => { let p: Vec<_> = (0..10).map(|i| { let r = if i % 2 == 0 { 1.0 } else { 0.42 }; let (s, c) = (i as f32 * std::f32::consts::PI / 5.0).sin_cos(); [s * r * w, -c * r * h] }).collect(); poly(&p) }
        "line" => (h * 0.12).max(0.5) - y.abs().max((x.abs() - w).max(0.0) * 2.0),
        _ => (w - x.abs()).min(h - y.abs()),
    }
}

pub fn blend(mode: &str, d: [f32; 3], s: [f32; 3]) -> [f32; 3] {
    let f = |g: fn(f32, f32) -> f32| [g(d[0], s[0]), g(d[1], s[1]), g(d[2], s[2])];
    match mode {
        "multiply" => f(|d, s| d * s), "screen" => f(|d, s| d + s - d * s), "add" => f(|d, s| (d + s).min(1.0)),
        "overlay" => f(|d, s| if d < 0.5 { 2.0 * d * s } else { 1.0 - 2.0 * (1.0 - d) * (1.0 - s) }),
        "darken" => f(f32::min), "lighten" => f(f32::max), "difference" => f(|d, s| (d - s).abs()), _ => s,
    }
}

/// Where photo coordinates land in the picture being drawn.
struct Place<'a> { p: &'a Photo, e: &'a Edit, view: [f32; 4], w: usize, h: usize, /** output pixels per photo pixel */ k: f32, long: f32 }
impl Place<'_> {
    fn to(&self, uv: [f32; 2]) -> [f32; 2] { let f = frame_uv(self.p, self.e, uv); [(f[0] - self.view[0]) / (self.view[2] - self.view[0]) * self.w as f32, (f[1] - self.view[1]) / (self.view[3] - self.view[1]) * self.h as f32] }
    /// Coverage of one stroke, with the part of the picture it touches: x, y, width and values.
    fn stroke(&self, s: &Stroke) -> Option<(usize, usize, usize, Vec<f32>)> {
        let r = (s.r * self.long * self.k).max(0.5);
        let q: Vec<[f32; 2]> = s.pts.iter().map(|p| self.to(*p)).collect();
        let lim = |i: usize, m: usize| { let (a, b) = q.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[i]), b.max(p[i]))); ((a - r - 1.0).clamp(0.0, m as f32) as usize, (b + r + 2.0).clamp(0.0, m as f32) as usize) };
        let ((x0, x1), (y0, y1)) = (lim(0, self.w), lim(1, self.h));
        if x0 >= x1 || y0 >= y1 { return None; }
        let mut c = vec![0.0f32; (x1 - x0) * (y1 - y0)];
        let edge = (r * s.soft).max(1.0);
        c.par_chunks_mut(x1 - x0).enumerate().for_each(|(j, row)| {
            let y = (y0 + j) as f32 + 0.5;
            for n in 0..q.len() {
                let (a, b) = (q[n], q[(n + 1).min(q.len() - 1)]);
                if n > 0 && n + 1 == q.len() || a[1].min(b[1]) - r - 1.0 > y || a[1].max(b[1]) + r + 1.0 < y { continue; }
                let from = ((a[0].min(b[0]) - r - 1.0).max(x0 as f32) as usize).min(x1) - x0;
                let to = ((a[0].max(b[0]) + r + 2.0).clamp(x0 as f32, x1 as f32) as usize) - x0;
                let (ex, ey) = (b[0] - a[0], b[1] - a[1]);
                let len = (ex * ex + ey * ey).max(1e-9);
                for (i, o) in row[from.min(to)..to].iter_mut().enumerate() {
                    let (px, py) = ((x0 + from + i) as f32 + 0.5 - a[0], y - a[1]);
                    let t = ((px * ex + py * ey) / len).clamp(0.0, 1.0);
                    let v = ((r + 0.5 - (px - ex * t).hypot(py - ey * t)) / edge).clamp(0.0, 1.0);
                    *o = o.max(if s.soft > 0.0 { v * v * (3.0 - 2.0 * v) } else { v });
                }
            }
        });
        Some((x0, y0, x1 - x0, c))
    }
}

static PICTURES: Mutex<Vec<((String, u64, usize), Arc<Frame>)>> = Mutex::new(vec![]);
/// A picture file shrunk to about the width it is shown at, with its full size.
fn picture(path: &str, rev: u64, want: f32) -> Option<(Arc<Frame>, f32, f32)> {
    let get = |id: &(String, u64, usize)| PICTURES.lock().ok()?.iter().find(|e| e.0 == *id).map(|e| e.1.clone());
    let put = |id, f: Arc<Frame>| { if let Ok(mut c) = PICTURES.lock() { if c.len() > 16 { c.remove(0); } c.push((id, f)); } };
    let id = (path.to_string(), rev, 0);
    let full = match get(&id) { Some(f) => f, None => { let f = Arc::new(crate::media::still(std::path::Path::new(path), 8192).ok()?); put(id, f.clone()); f } };
    let (w, h) = (full.w as f32, full.h as f32);
    let mut step = 1;
    while w / (step * 2) as f32 >= want.max(1.0) && full.w / (step * 2) > 0 && full.h / (step * 2) > 0 { step *= 2; }
    if step == 1 { return Some((full, w, h)); }
    let id = (path.to_string(), rev, step);
    let f = match get(&id) { Some(f) => f, None => { let f = Arc::new(crate::media::resize(&full, full.w / step, full.h / step)); put(id, f.clone()); f } };
    Some((f, w, h))
}
fn sample(f: &Frame, u: f32, v: f32) -> [f32; 4] {
    let (x, y) = (u * f.w as f32 - 0.5, v * f.h as f32 - 0.5);
    let (i, j) = (x.floor(), y.floor());
    let mut o = [0.0f32; 4];
    for (dx, dy, k) in [(0, 0, (1.0 - x + i) * (1.0 - y + j)), (1, 0, (x - i) * (1.0 - y + j)), (0, 1, (1.0 - x + i) * (y - j)), (1, 1, (x - i) * (y - j))] {
        let (a, b) = (i as i64 + dx, j as i64 + dy);
        if a < 0 || b < 0 || a >= f.w as i64 || b >= f.h as i64 { continue; }
        let p = f.px[b as usize * f.w + a as usize];
        let al = p[3] as f32 / 255.0 * k;
        for c in 0..3 { o[c] += p[c] as f32 / 255.0 * al; }
        o[3] += al;
    }
    if o[3] > 1e-5 { for c in 0..3 { o[c] /= o[3]; } }
    o
}

/// Draw every layer over `out`, which is `view` of the final frame at `w` x `h`.
pub fn draw(out: &mut [[u8; 3]], p: &Photo, e: &Edit, view: [f32; 4], w: usize, h: usize) {
    let Some(full) = p.levels.first().filter(|_| w * h > 0 && out.len() == w * h) else { return };
    let mut g = Place { p, e, view, w, h, k: 1.0, long: full.w.max(full.h) as f32 };
    let (a, b) = (g.to([0.4, 0.5]), g.to([0.6, 0.5]));
    g.k = (b[0] - a[0]).hypot(b[1] - a[1]) / (0.2 * full.w as f32);
    for l in e.layers.iter().filter(|l| !l.hide && l.opacity > 0.0) {
        // colour and alpha of this layer for one output pixel
        let c = g.to(l.at);
        let (sn, cs) = l.rot.to_radians().sin_cos();
        let z = g.k * (l.scale / 100.0).max(0.001);
        let local = move |i: usize| { let (x, y) = ((i % w) as f32 + 0.5 - c[0], (i / w) as f32 + 0.5 - c[1]); [x * cs + y * sn, y * cs - x * sn] };
        let framed = |f: Arc<Frame>, fw: f32, fh: f32| -> Box<dyn Fn(usize, [u8; 3]) -> [f32; 4] + Sync> { Box::new(move |i, _| { let q = local(i); let (u, v) = (q[0] / fw + 0.5, q[1] / fh + 0.5); if (-0.01..1.01).contains(&u) && (-0.01..1.01).contains(&v) { sample(&f, u, v) } else { [0.0; 4] } }) };
        let paint: Box<dyn Fn(usize, [u8; 3]) -> [f32; 4] + Sync> = match &l.kind {
            LayerKind::Paint { strokes } => {
                let mut px = vec![[0.0f32; 4]; w * h];
                for s in strokes { let Some((x, y, n, cov)) = g.stroke(s) else { continue }; let col = s.color.map(|v| v as f32 / 255.0); px.par_chunks_mut(w).skip(y).zip(cov.par_chunks(n)).for_each(|(row, cov)| for (o, &k) in row[x..].iter_mut().zip(cov) {
                    if k <= 0.0 { continue; }
                    if s.erase { o[3] *= 1.0 - k; continue; }
                    let a = k + o[3] * (1.0 - k);
                    for j in 0..3 { o[j] = (col[j] * k + o[j] * o[3] * (1.0 - k)) / a; }
                    o[3] = a;
                }); }
                Box::new(move |i, _| px[i])
            }
            LayerKind::Image { path, rev } => { let Some((f, iw, ih)) = picture(path, *rev, 0.0).and_then(|(_, iw, _)| picture(path, *rev, iw * z)) else { continue }; framed(f, iw * z, ih * z) }
            LayerKind::Text { text } => { let (f, tw, th) = crate::compose::text_image(text, full.w as u32, full.h as u32, z.min(4.0) as f64); framed(f, tw as f32 * z, th as f32 * z) }
            LayerKind::Shape { shape, w: sw, h: sh, color } => { let col = hex(color).map(|v| v as f32 / 255.0); let (hw, hh) = (sw * g.long * z / 2.0, sh * g.long * z / 2.0); Box::new(move |i, _| { let q = local(i); [col[0], col[1], col[2], (shape_dist(shape, q[0], q[1], hw, hh) + 0.5).clamp(0.0, 1.0)] }) }
            LayerKind::Adjust { adj } => { let t = Prep::new(adj); Box::new(move |_, d| { let c = d.map(|v| LIN8[v as usize]); let r = t.px(c, c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2]); [r[0], r[1], r[2], 1.0] }) }
        };
        let mask = (!l.mask.is_empty()).then(|| {
            let mut m = vec![1.0f32; w * h];
            for s in &l.mask { if let Some((x, y, n, cov)) = g.stroke(s) { for (row, cov) in m.chunks_mut(w).skip(y).zip(cov.chunks(n)) { for (o, k) in row[x..].iter_mut().zip(cov) { *o = if s.erase { *o * (1.0 - k) } else { *o + (1.0 - *o) * k }; } } } }
            m
        });
        let op = (l.opacity / 100.0).min(1.0);
        out.par_iter_mut().enumerate().with_min_len(2048).for_each(|(i, o)| {
            let m = op * mask.as_ref().map_or(1.0, |m| m[i]);
            if m <= 0.0 { return; }
            let s = paint(i, *o);
            let a = s[3] * m;
            if a <= 0.0 { return; }
            let d = o.map(|v| v as f32 / 255.0);
            let r = blend(&l.blend, d, [s[0], s[1], s[2]]);
            for j in 0..3 { o[j] = ((d[j] + (r[j] - d[j]) * a) * 255.0 + 0.5) as u8; }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo::{self, Img};
    fn grey() -> Photo { Photo { path: "x".into(), levels: vec![Img { w: 200, h: 100, px: vec![[crate::grade::to_lin(128.0 / 255.0); 3]; 20000] }], camera: String::new() } }
    fn at(px: &[[u8; 3]], w: usize, x: f32, y: f32) -> [u8; 3] { px[(y * (px.len() / w) as f32) as usize * w + (x * w as f32) as usize] }
    const ALL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
    #[test]
    fn paint_mask_shape_and_order() {
        let red = Stroke { pts: vec![[0.2, 0.5], [0.8, 0.5]], r: 0.1, soft: 0.0, color: [255, 0, 0], erase: false };
        let mut e = Edit { layers: vec![Layer { kind: LayerKind::Paint { strokes: vec![red.clone()] }, ..Default::default() }], ..Default::default() };
        let r = photo::render(&grey(), &e, ALL, 200, 100);
        assert_eq!((at(&r, 200, 0.5, 0.5), at(&r, 200, 0.5, 0.05)), ([255, 0, 0], [128, 128, 128]));
        e.layers[0].mask.push(Stroke { pts: vec![[0.5, 0.5]], r: 0.05, erase: true, ..red.clone() });
        let r = photo::render(&grey(), &e, ALL, 200, 100);
        assert_eq!((at(&r, 200, 0.5, 0.5), at(&r, 200, 0.3, 0.5)), ([128; 3], [255, 0, 0]), "the mask hides only where it was painted");
        e.layers.push(Layer { kind: LayerKind::Shape { shape: "ellipse".into(), w: 0.3, h: 0.3, color: "#0000ff".into() }, ..Default::default() });
        for s in SHAPES { if let LayerKind::Shape { shape, .. } = &mut e.layers[1].kind { *shape = s.into(); } assert_eq!(at(&photo::render(&grey(), &e, ALL, 200, 100), 200, 0.5, 0.5), [0, 0, 255], "{s} covers its middle"); }
        e.layers[1].blend = "multiply".into(); e.layers[1].opacity = 50.0;
        assert_eq!(at(&photo::render(&grey(), &e, ALL, 200, 100), 200, 0.5, 0.5), [64, 64, 128]);
    }
    #[test]
    fn layers_stick_to_the_photo_when_cropped_or_zoomed() {
        let e = Edit { crop: [0.5, 0.0, 1.0, 1.0], layers: vec![Layer { at: [0.75, 0.5], kind: LayerKind::Shape { shape: "rect".into(), w: 0.1, h: 0.1, color: "#ffffff".into() }, ..Default::default() }], ..Default::default() };
        let r = photo::render(&grey(), &e, ALL, 100, 100);
        assert_eq!((at(&r, 100, 0.5, 0.5), at(&r, 100, 0.5, 0.38), at(&r, 100, 0.5, 0.42)), ([255; 3], [128; 3], [255; 3]));
        let z = photo::render(&grey(), &e, [0.25, 0.25, 0.75, 0.75], 100, 100);
        assert_eq!((at(&z, 100, 0.5, 0.5), at(&z, 100, 0.5, 0.2)), ([255; 3], [128; 3]));
    }
    #[test]
    fn adjustment_text_and_saved_files() {
        let e = Edit { layers: vec![Layer { kind: LayerKind::Adjust { adj: Box::new(Adj { exposure: 1.0, ..Default::default() }) }, ..Default::default() }, Layer { kind: LayerKind::Text { text: Text { s: "Өү".into(), size: 60.0, ..Default::default() } }, ..Default::default() }], ..Default::default() };
        let r = photo::render(&grey(), &e, ALL, 200, 100);
        assert!(at(&r, 200, 0.02, 0.05)[0] > 160 && r.iter().filter(|p| p[0] > 250).count() > 100);
        assert_eq!(serde_json::from_str::<Edit>(&serde_json::to_string(&e).unwrap()).unwrap(), e);
        assert!(serde_json::from_str::<Edit>("{}").unwrap().layers.is_empty(), "edits saved before layers existed still open");
    }
}
