//! Draws one moment of a project. Preview and export both come through `Compositor::frame`, only
//! the size differs. Positions are worked out in project pixels, blending happens in sRGB.
use crate::grade::{self, Adj, LUMA, Prep, to_lin};
use crate::media::{self, Frame, Source};
use crate::model::{BLENDS, Clip, Kind, Project, Text, hex};
use ab_glyph::{Font, FontRef, OutlineCurve, OutlinedGlyph, PxScale, ScaleFont, point};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

/// Where a layer lands, in project pixels. `cx`, `cy` is the middle, `rot` is in radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayerBox { pub cx: f64, pub cy: f64, pub w: f64, pub h: f64, pub rot: f64 }

/// How much a picture of `sw` x `sh` is enlarged to fit or fill the project.
fn fitted(p: &Project, c: &Clip, sw: f64, sh: f64) -> f64 { let (a, b) = (p.w as f64 / sw, p.h as f64 / sh); if c.fit == "fill" { a.max(b) } else { a.min(b) } }
fn layer_box(p: &Project, c: &Clip, lt: f64, sw: f64, sh: f64) -> LayerBox {
    let mut b = own_box(p, c, lt, sw, sh);
    if c.kind == Kind::Adjust { return b; }
    // follow the parents; the limit also ends a loop of clips that follow each other
    let (t, mut up) = (c.start + lt, c.parent.as_deref());
    for _ in 0..8 {
        let Some(q) = up.and_then(|i| p.clip(i)).filter(|q| q.id != c.id) else { break };
        let l = (t - q.start).clamp(0., q.dur);
        let (s, r) = (q.val("scale", l) / 100., q.val("rot", l).to_radians());
        let (w, h) = (p.w as f64, p.h as f64);
        let (x, y) = ((b.cx - w / 2.) * s, (b.cy - h / 2.) * s);
        b.cx = w * (0.5 + q.val("x", l) / 100.) + x * r.cos() - y * r.sin();
        b.cy = h * (0.5 + q.val("y", l) / 100.) + x * r.sin() + y * r.cos();
        b.w *= s; b.h *= s; b.rot += r;
        up = q.parent.as_deref();
    }
    b
}
fn own_box(p: &Project, c: &Clip, lt: f64, sw: f64, sh: f64) -> LayerBox {
    let (w, h) = (p.w as f64, p.h as f64);
    if c.kind == Kind::Adjust { return LayerBox { cx: w / 2., cy: h / 2., w, h, rot: 0. }; }
    let k = c.val("scale", lt) / 100. * if matches!(c.kind, Kind::Text | Kind::Shape) { 1. } else { fitted(p, c, sw, sh) };
    LayerBox { cx: w * (0.5 + c.val("x", lt) / 100.), cy: h * (0.5 + c.val("y", lt) / 100.), w: sw * k, h: sh * k, rot: c.val("rot", lt).to_radians() }
}

// ---------------------------------------------------------------- colour

const N: usize = 33;
/// A `Prep` sampled into a cube. Video has 8-bit input, so this is as good as working out every
/// pixel and several times faster.
struct Cube(Vec<[f32; 4]>);
impl Cube {
    fn new(a: &Adj) -> Cube {
        let p = Prep::new(a);
        let l: [f32; N] = std::array::from_fn(|i| to_lin(i as f32 / (N - 1) as f32));
        let mut v = vec![[0.; 4]; N * N * N];
        v.par_chunks_mut(N * N).enumerate().for_each(|(b, s)| for (i, o) in s.iter_mut().enumerate() {
            let c = [l[i % N], l[i / N], l[b]];
            let c = p.px(c, luma(c)); *o = [c[0], c[1], c[2], 0.];
        });
        Cube(v)
    }
    #[inline]
    fn at(&self, c: [f32; 4]) -> [f32; 4] {
        let q: [f32; 4] = std::array::from_fn(|k| c[k].clamp(0., 1.) * (N - 1) as f32);
        let i: [usize; 3] = std::array::from_fn(|k| (q[k] as i32 as usize).min(N - 2));
        let f: [f32; 3] = std::array::from_fn(|k| q[k] - i[k] as f32);
        let at = i[0] + i[1] * N + i[2] * N * N;
        let v = &self.0[at..at + N * N + N + 2];
        let mix = |a: [f32; 4], b: [f32; 4], t: f32| -> [f32; 4] { std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t) };
        let face = |o: usize| mix(mix(v[o], v[o + 1], f[0]), mix(v[o + N], v[o + N + 1], f[0]), f[1]);
        mix(face(0), face(N * N), f[2])
    }
}

// ---------------------------------------------------------------- blur

/// Three box blurs, close to a Gaussian.
fn soften<const C: usize>(px: &mut Vec<[f32; C]>, w: usize, h: usize, sigma: f32) {
    let r = (((4. * sigma * sigma + 1.).sqrt() - 1.) / 2.).max(0.);
    if r < 0.05 || w == 0 || h == 0 { return; }
    let (n, part) = (r as usize, r.fract()); // a fraction of the outermost samples makes the radius smooth
    let k = 1. / (2. * r + 1.);
    let pass = |src: &[[f32; C]], w: usize| { // blurs along rows and turns the picture on its side
        let h = src.len() / w;
        let mut rows = vec![[0f32; C]; src.len()];
        rows.par_chunks_mut(w).zip(src.par_chunks(w)).for_each(|(o, s)| {
            let mut tmp = s.to_vec();
            for _ in 0..3 {
                let at = |t: &[[f32; C]], i: isize| t[i.clamp(0, w as isize - 1) as usize];
                let mut sum = [0f32; C];
                for i in -(n as isize)..=n as isize { let v = at(&tmp, i); for c in 0..C { sum[c] += v[c]; } }
                for x in 0..w as isize {
                    let (a, b, z) = (at(&tmp, x - n as isize - 1), at(&tmp, x + n as isize + 1), at(&tmp, x - n as isize));
                    for c in 0..C { o[x as usize][c] = (sum[c] + (a[c] + b[c]) * part) * k; sum[c] += b[c] - z[c]; }
                }
                tmp.copy_from_slice(o);
            }
        });
        let mut out = vec![[0f32; C]; src.len()];
        out.par_chunks_mut(h).enumerate().for_each(|(x, col)| for (y, v) in col.iter_mut().enumerate() { *v = rows[y * w + x]; });
        out
    };
    let t = pass(px, w);
    *px = pass(&t, h);
}
/// Blur a picture by `r` of its own pixels. The result is smaller, since the detail is gone.
fn blurred(f: &Frame, opaque: bool, r: f32) -> Frame {
    let mut d = 1;
    while d * 2 <= (r / 4.) as usize { d *= 2; }
    let (w, h) = (f.w.div_ceil(d), f.h.div_ceil(d));
    let mut px = vec![[0f32; 4]; w * h];
    px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let ys = y * f.h / h..((y + 1) * f.h).div_ceil(h);
        for (x, o) in row.iter_mut().enumerate() {
            let xs = x * f.w / w..((x + 1) * f.w).div_ceil(w);
            let n = 1. / (xs.len() * ys.len()) as f32;
            if opaque {
                let mut s = [0u32; 4];
                for y in ys.clone() { for p in &f.px[y * f.w..][xs.clone()] { for i in 0..4 { s[i] += p[i] as u32; } } }
                *o = s.map(|v| v as f32 * n); o[3] = 1.;
                continue;
            }
            for y in ys.clone() { for p in &f.px[y * f.w..][xs.clone()] { let a = p[3] as f32 / 255. * n; for i in 0..3 { o[i] += p[i] as f32 * a; } o[3] += a; } }
        }
    });
    soften(&mut px, w, h, r * 0.42 / d as f32);
    Frame { w, h, px: px.par_iter().map(|p| { let k = 1. / p[3].max(1e-4); [(p[0] * k + 0.5) as u8, (p[1] * k + 0.5) as u8, (p[2] * k + 0.5) as u8, (p[3] * 255. + 0.5) as u8] }).collect() }
}

// ---------------------------------------------------------------- text

struct Fonts { inter: FontRef<'static>, semi: FontRef<'static>, black: FontRef<'static>, playfair: FontRef<'static>, caveat: FontRef<'static>, courier: FontRef<'static> }
static FONTS: LazyLock<Fonts> = LazyLock::new(|| {
    macro_rules! f { ($n:literal) => { FontRef::try_from_slice(include_bytes!(concat!("../assets/fonts/", $n, ".ttf"))).expect("built-in font") } }
    Fonts { inter: f!("Inter-Regular"), semi: f!("Inter-SemiBold"), black: f!("Inter-Black"), playfair: f!("Playfair-Bold"), caveat: f!("Caveat-Bold"), courier: f!("CourierPrime-Bold") }
});
fn font(name: &str, weight: f64) -> &'static FontRef<'static> {
    let f = &*FONTS;
    match name { "Inter Black" => &f.black, "Playfair Display" => &f.playfair, "Caveat" => &f.caveat, "Courier Prime" => &f.courier, _ if weight >= 800. => &f.black, _ if weight >= 550. => &f.semi, _ => &f.inter }
}
/// The chosen font, or Inter for letters it lacks.
fn font_for(x: &Text, c: char) -> &'static FontRef<'static> { let f = font(&x.font, x.weight); if f.glyph_id(c).0 != 0 { f } else { font("Inter", x.weight) } }
fn skipped(c: char) -> bool { c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}') }
fn em(f: &FontRef, px: f32) -> PxScale { PxScale::from(px * f.height_unscaled() / f.units_per_em().unwrap_or(1000.)) }

struct Line { first: usize, chars: Vec<char>, width: f32 }
/// Break into lines on the whole text, so typing on does not move words about.
fn lines(x: &Text, px: f32, track: f32, wrap: f32) -> Vec<Line> {
    let wide = |s: &[char]| -> f32 {
        let end = s.iter().rposition(|c| !c.is_whitespace()).map_or(0, |i| i + 1);
        s[..end].iter().enumerate().filter(|(_, c)| !skipped(**c)).map(|(i, &c)| {
            let f = font_for(x, c);
            let s2 = f.as_scaled(em(f, px));
            let kern = s.get(i + 1).filter(|n| i + 1 < end && std::ptr::eq(font_for(x, **n), f)).map_or(0., |&n| s2.kern(f.glyph_id(c), f.glyph_id(n)));
            s2.h_advance(f.glyph_id(c)) + kern + track
        }).sum()
    };
    let (mut out, mut at) = (vec![], 0);
    let mut push = |c: Vec<char>, at: &mut usize| { let n = c.len(); out.push(Line { first: *at, width: wide(&c), chars: c }); *at += n; };
    for para in x.s.split('\n') {
        let mut cur: Vec<char> = vec![];
        for word in para.split_inclusive(' ') {
            let mut both = cur.clone();
            both.extend(word.chars());
            if !cur.is_empty() && wide(&both) > wrap { push(std::mem::replace(&mut cur, word.chars().collect()), &mut at); } else { cur = both; }
        }
        push(cur, &mut at);
        at += 1; // the line break
    }
    out
}
/// Squared distance from each pixel to the letters. Partly covered pixels count as partly there.
fn distance(m: &[[f32; 1]], w: usize, h: usize) -> Vec<f32> {
    fn line(f: &[f32], out: &mut [f32]) { // Felzenszwalb and Huttenlocher; f64 because FAR swallows small numbers in f32
        let (mut v, mut z, mut k) = (vec![0usize; f.len()], vec![f64::MIN; f.len() + 1], 0);
        let up = |q: usize| f[q] as f64 + (q * q) as f64;
        z[1] = f64::MAX;
        for q in 1..f.len() {
            let cross = |r: usize| (up(q) - up(r)) / (2 * (q - r)) as f64;
            let mut s = cross(v[k]);
            while s <= z[k] && k > 0 { k -= 1; s = cross(v[k]); }
            if s > z[k] { k += 1; }
            v[k] = q; z[k] = s; z[k + 1] = f64::MAX;
        }
        k = 0;
        for (q, o) in out.iter_mut().enumerate() { while z[k + 1] < q as f64 { k += 1; } *o = (q as f32 - v[k] as f32).powi(2) + f[v[k]]; }
    }
    const FAR: f32 = 1e9;
    let mut side = vec![0f32; w * h];
    side.par_chunks_mut(h).enumerate().for_each(|(x, o)| {
        let col: Vec<f32> = (0..h).map(|y| { let c = m[y * w + x][0]; if c < 0.02 { FAR } else { (1. - c).powi(2) } }).collect();
        line(&col, o);
    });
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| line(&(0..w).map(|x| side[x * h + y]).collect::<Vec<_>>(), o));
    out
}
/// A finished text block. `w`, `h` are its size in project pixels.
struct Block { frame: Arc<Frame>, w: f64, h: f64 }
fn text_px(p: &Project, x: &Text) -> f64 { (x.size / 100. * p.w.min(p.h) as f64 * 1.2).max(4.) }
fn typed(x: &Text, lt: f64) -> usize {
    let n = x.s.chars().count();
    if x.anim == "type" && x.anim_dur > 0. && lt < x.anim_dur { (n as f64 * (lt / x.anim_dur).clamp(0., 1.)) as usize } else { n }
}
/// Draw text at `k` pixels per project pixel, showing the first `show` letters.
fn block(p: &Project, x: &Text, show: usize, k: f64) -> Block {
    let px = text_px(p, x);
    let base = lines(x, px as f32, (x.track / 100. * px) as f32, p.w as f32 * 0.92);
    let edge = x.outline.max(0.) / 100. * px;
    let (pad, lh) = (px * 0.35 + edge, px * x.line);
    let tw = base.iter().fold(1f64, |m, l| m.max(l.width as f64));
    let (bw, bh) = (tw + pad * 2., (lh * base.len() as f64 + pad * 1.4).max(1.));
    let k = k.min(4096. / bw).min(4096. / bh).max(1e-3);
    let (w, h) = (((bw * k).ceil() as usize).max(1), ((bh * k).ceil() as usize).max(1));
    let mut ink = vec![[0f32; 1]; w * h];
    let (fpx, track, slant) = ((px * k) as f32, (x.track / 100. * px * k) as f32, if x.italic { 0.21 } else { 0. });
    for (i, l) in base.iter().enumerate() {
        let mut at = (pad + match x.align.as_str() { "left" => 0., "right" => tw - l.width as f64, _ => (tw - l.width as f64) / 2. }) * k;
        let main = font(&x.font, x.weight).as_scaled(em(font(&x.font, x.weight), fpx));
        let y = (pad * 0.7 + lh * (i as f64 + 0.5)) * k + (main.ascent() + main.descent()) as f64 / 2.;
        for (j, &c) in l.chars.iter().enumerate() {
            if l.first + j >= show { break; }
            if skipped(c) { continue; }
            let f = font_for(x, c);
            let (id, scale) = (f.glyph_id(c), em(f, fpx));
            let s = f.as_scaled(scale);
            if let Some(mut o) = f.outline(id) {
                if slant != 0. {
                    let lean = |p: &mut ab_glyph::Point| p.x += p.y * slant;
                    for c in &mut o.curves { match c { OutlineCurve::Line(a, b) => { lean(a); lean(b); } OutlineCurve::Quad(a, b, c) => { lean(a); lean(b); lean(c); } OutlineCurve::Cubic(a, b, c, d) => { lean(a); lean(b); lean(c); lean(d); } } }
                    let (a, b) = (o.bounds.min.y * slant, o.bounds.max.y * slant);
                    o.bounds.min.x += a.min(b); o.bounds.max.x += a.max(b);
                }
                let g = OutlinedGlyph::new(id.with_scale_and_position(scale, point(at as f32, y as f32)), o, s.scale_factor());
                let b = g.px_bounds();
                g.draw(|gx, gy, c| {
                    let (x, y) = (gx as i64 + b.min.x as i64, gy as i64 + b.min.y as i64);
                    if x >= 0 && y >= 0 && x < w as i64 && y < h as i64 { let o = &mut ink[y as usize * w + x as usize][0]; *o = o.max(c.min(1.)); }
                });
            }
            let kern = l.chars.get(j + 1).filter(|n| std::ptr::eq(font_for(x, **n), f)).map_or(0., |&n| s.kern(id, f.glyph_id(n)));
            at += (s.h_advance(id) + kern + track) as f64;
        }
    }
    let rim: Option<Vec<f32>> = (edge > 0.).then(|| { let r = (edge * k) as f32; distance(&ink, w, h).into_iter().map(|d| (r - d.sqrt() + 1.).clamp(0., 1.)).collect() });
    let boxed = x.boxed && show > 0;
    let shade = (x.shadow > 0. && !x.boxed).then(|| {
        let mut s = match &rim { Some(r) => r.iter().map(|v| [*v]).collect(), None => ink.clone() };
        soften(&mut s, w, h, (px * 0.08 * k) as f32);
        s
    });
    let (fill, line, back) = (hex(&x.color), hex(&x.outline_color), hex(&x.box_color));
    let drop = (px * 0.03 * k).round() as usize;
    let mut out = vec![[0u8; 4]; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| for (n, o) in row.iter_mut().enumerate() {
        let i = y * w + n;
        let (mut c, mut a) = ([0f32; 3], 0f32); // premultiplied
        let mut over = |col: [u8; 3], m: f32| { for j in 0..3 { c[j] = c[j] * (1. - m) + col[j] as f32 * m; } a = a * (1. - m) + m; };
        if boxed {
            let r = (px * 0.18 * k) as f32;
            let (hx, hy) = (w as f32 / 2., h as f32 / 2.);
            let (ex, ey) = ((n as f32 + 0.5 - hx).abs() - hx + r, (y as f32 + 0.5 - hy).abs() - hy + r);
            over(back, if ex > 0. && ey > 0. { (r - ex.hypot(ey) + 0.5).clamp(0., 1.) } else { 1. });
        }
        if let Some(s) = &shade { if y >= drop { over([0; 3], s[i - drop * w][0] * x.shadow as f32 / 100.); } }
        if let Some(r) = &rim { over(line, r[i]); }
        over(fill, ink[i][0]);
        if a > 0. { *o = [(c[0] / a + 0.5) as u8, (c[1] / a + 0.5) as u8, (c[2] / a + 0.5) as u8, (a * 255. + 0.5) as u8]; }
    });
    Block { frame: Arc::new(Frame { w, h, px: out }), w: w as f64 / k, h: h as f64 / k }
}

// ---------------------------------------------------------------- transitions

/// Wipes: shape number and how soft the edge is.
fn wipe(kind: &str) -> Option<(u8, f32)> {
    let i = ["wipe", "wipel", "wiped", "wipeu", "diag", "clock", "iris", "irisbox", "barn", "blinds", "checker", "blocks", "ink"].iter().position(|k| *k == kind)? as u8 + 1;
    Some((i, match i { 13 => 0.22, 5 => 0.08, _ => 0.015 }))
}
fn way(kind: &str) -> Option<(f64, f64)> {
    Some(match kind { "push" | "slide" | "whip" => (1., 0.), "pushr" | "slider" => (-1., 0.), "pushu" | "slideu" => (0., 1.), "pushd" | "slided" => (0., -1.), _ => return None })
}
fn hash(x: f32, y: f32) -> f32 {
    let f = |v: f32| (v * 0.1031).rem_euclid(1.);
    let q = [f(x), f(y), f(x)];
    let d = q[0] * (q[1] + 33.33) + q[1] * (q[2] + 33.33) + q[2] * (q[0] + 33.33);
    ((q[0] + q[1] + 2. * d) * (q[2] + d)).rem_euclid(1.)
}
fn cloud(x: f32, y: f32) -> f32 {
    let (i, j) = (x.floor(), y.floor());
    let (f, g) = (x - i, y - j);
    let (f, g) = (f * f * (3. - 2. * f), g * g * (3. - 2. * g));
    let (a, b) = (hash(i, j) * (1. - f) + hash(i + 1., j) * f, hash(i, j + 1.) * (1. - f) + hash(i + 1., j + 1.) * f);
    a * (1. - g) + b * g
}
/// When, from 0 to 1, a point of the frame starts to show the next clip.
fn reveal(kind: u8, x: f32, y: f32, aspect: f32) -> f32 {
    let (qx, qy) = ((x - 0.5) * aspect, y - 0.5);
    match kind {
        1 => x, 2 => 1. - x, 3 => y, 4 => 1. - y, 5 => (x + y) / 2.,
        6 => (qx.atan2(-qy) / std::f32::consts::TAU).rem_euclid(1.),
        7 => qx.hypot(qy) / (aspect / 2.).hypot(0.5),
        8 => (x - 0.5).abs().max(qy.abs()) * 2.,
        9 => (x - 0.5).abs() * 2.,
        10 => (x * 9.).fract(),
        11 => 0.5 * (((x * 12.).floor() + (y * 7.).floor()) % 2.) + 0.5 * (x * 12.).fract(),
        12 => hash((x * 28.).floor() + 3., (y * 16.).floor() + 3.),
        _ => ((cloud(x * aspect * 4., y * 4.) * 0.6 + cloud(x * aspect * 11., y * 11.) * 0.4 - 0.12) * 1.3).clamp(0., 1.),
    }
}
fn smooth(a: f32, b: f32, x: f32) -> f32 { let t = ((x - a) / (b - a)).clamp(0., 1.); t * t * (3. - 2. * t) }

// ---------------------------------------------------------------- drawing one layer

#[derive(Clone)]
struct Key { c: [f32; 2], dir: [f32; 2], sim: f32, soft: f32, spill: f32 }
fn chroma(c: [f32; 3]) -> [f32; 2] { [-0.1146 * c[0] - 0.3854 * c[1] + 0.5 * c[2], 0.5 * c[0] - 0.4542 * c[1] - 0.0458 * c[2]] }
fn luma(c: [f32; 3]) -> f32 { c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2] }

/// Everything about one layer at one moment, with sliders already scaled to 0..=1.
#[derive(Clone)]
struct Draw {
    tex: Option<Arc<Frame>>, // none for an adjust clip, which works on what is below it
    opaque: bool, b: LayerBox,
    /// Top left pixel when the picture lands one to one on the output.
    exact: Option<(i64, i64)>,
    crop: [f64; 4], radius: f64, flip: (bool, bool),
    alpha: f32, gain: f32, flash: [f32; 4], /** when each pixel changes over, softness, progress */ wipe: Option<(Arc<Vec<f32>>, f32, f32)>, blend: usize,
    cube: Option<Arc<Cube>>, vignette: f32, grain: f32, seed: u32, key: Option<Key>,
    blur: f32, sharpen: f32, glow: f32, split: f32, pixel: f32, wave: f32, scan: f32, poster: f32, invert: f32,
    t: f32,
    /// Height of an output pixel in project pixels.
    step: f32,
}
struct Out { w: usize, h: usize, pw: f64, ph: f64 }

/// Bilinear, `u` and `v` 0..=1. Everything comes back 0..=1 with straight alpha.
#[inline(always)]
fn sample(f: &Frame, opaque: bool, u: f32, v: f32) -> [f32; 4] {
    let (x, y) = ((u * f.w as f32 - 0.5).clamp(0., (f.w - 1) as f32), (v * f.h as f32 - 0.5).clamp(0., (f.h - 1) as f32));
    let (i, j) = (x as i32 as usize, y as i32 as usize);
    let (fx, fy) = (x - i as f32, y - j as f32);
    let (i2, j2) = ((i + 1).min(f.w - 1), (j + 1).min(f.h - 1));
    let (r0, r1) = (&f.px[j * f.w..][..f.w], &f.px[j2 * f.w..][..f.w]);
    let p = [r0[i], r0[i2], r1[i], r1[i2]];
    if opaque || p.iter().all(|p| p[3] == 255) { // whole numbers, two channels per multiply
        let w3 = (fx * fy * 256. + 0.5) as i32 as u32;
        let w1 = ((fx * 256. + 0.5) as i32 as u32).saturating_sub(w3);
        let w2 = ((fy * 256. + 0.5) as i32 as u32).saturating_sub(w3).min(256 - w1 - w3);
        let w = [256 - w1 - w2 - w3, w1, w2, w3];
        let (mut e, mut o) = (0u32, 0u32);
        for n in 0..4 { let v = u32::from_le_bytes(p[n]); e += (v & 0xFF_00FF) * w[n]; o += (v >> 8 & 0xFF_00FF) * w[n]; }
        const K: f32 = 1. / 65280.;
        return [(e & 0xFFFF) as i32 as f32 * K, (o & 0xFFFF) as i32 as f32 * K, (e >> 16) as i32 as f32 * K, 1.];
    }
    if p.iter().all(|p| p[3] == 0) { return [0.; 4]; }
    let p = p.map(|p| p.map(|v| v as f32));
    let mut k = [(1. - fx) * (1. - fy), fx * (1. - fy), (1. - fx) * fy, fx * fy];
    for n in 0..4 { k[n] *= p[n][3] / 255.; }
    let a = k.iter().sum::<f32>();
    if a < 1e-4 { return [0.; 4]; }
    for v in &mut k { *v /= a; }
    let mut c: [f32; 4] = std::array::from_fn(|c| (p[0][c] * k[0] + p[1][c] * k[1] + p[2][c] * k[2] + p[3][c] * k[3]) * (1. / 255.));
    c[3] = a;
    c
}
/// Where a row of pixels lies on the clip and in the project, as start and step.
struct Along { u: (f32, f32), v: (f32, f32), x: (f32, f32), y: f32 }

impl Draw {
    /// Nothing changes the colour of a pixel.
    fn plain(&self) -> bool { self.cube.is_none() && self.vignette == 0. && self.grain == 0. && self.poster == 0. && self.invert == 0. && self.scan == 0. && self.gain == 1. && self.flash[3] == 0. }
    /// No neighbours needed and no edge inside the picture.
    fn simple(&self) -> bool { self.exact.is_some() && self.crop == [0.; 4] && self.radius == 0. && self.wipe.is_none() && self.key.is_none() && self.blur == 0. && self.sharpen == 0. && self.glow == 0. && self.split == 0. && self.pixel == 0. && self.wave == 0. }
    fn copies(&self) -> bool { self.simple() && self.plain() && self.opaque && self.alpha >= 1. && self.blend == 0 }
    fn hides_all(&self, o: &Out) -> bool {
        self.copies() && self.exact.zip(self.tex.as_ref()).is_some_and(|((x, y), f)| x <= 0 && y <= 0 && x + f.w as i64 >= o.w as i64 && y + f.h as i64 >= o.h as i64)
    }
    /// Colours for a row, one effect at a time so each loop stays tight.
    fn colour(&self, px: &mut [[f32; 4]], a: &Along, ph: f32) {
        fn each(px: &mut [[f32; 4]], f: impl Fn(usize, [f32; 3]) -> [f32; 3]) { for (i, p) in px.iter_mut().enumerate() { let c = f(i, [p[0], p[1], p[2]]); *p = [c[0], c[1], c[2], p[3]]; } }
        if let Some(q) = &self.cube { for p in px.iter_mut().filter(|p| p[3] > 0.) { let c = q.at(*p); *p = [c[0], c[1], c[2], p[3]]; } }
        if self.vignette != 0. { each(px, |i, c| grade::vignette(c, a.u.0 + a.u.1 * i as f32, a.v.0 + a.v.1 * i as f32, self.vignette)); }
        if self.grain > 0. { let y = (a.y * 0.75) as i32; each(px, |i, c| grade::grain(c, grade::noise(((a.x.0 + a.x.1 * i as f32) * 0.75) as i32, y, self.seed), self.grain)); }
        if self.poster > 0. { let n = 24. - 21. * self.poster.sqrt(); each(px, |_, c| c.map(|v| (v * n + 0.5).floor() / n)); }
        if self.invert > 0. { each(px, |_, c| c.map(|v| v + (1. - 2. * v) * self.invert)); }
        if self.scan > 0. { // how much of this row's height is dark, so small previews do not flicker
            let dark = |y: f32| { let z = y / ph * 180.; z.floor() * 0.5 + (z.fract() - 0.5).max(0.) };
            let (t, b) = ((a.y - self.step / 2.).max(0.), a.y + self.step / 2.);
            let k = 1. - self.scan * 0.55 * (dark(b) - dark(t)) / ((b - t) / ph * 180.);
            each(px, |_, c| c.map(|v| v * k));
        }
        if self.gain != 1. || self.flash[3] > 0. { let f = self.flash; each(px, |_, c| std::array::from_fn(|i| (c[i] * self.gain).clamp(0., 1.) * (1. - f[3]) + f[i] * f[3])); }
    }
    /// Blend a finished row onto the picture. The fourth number is how much of it to use.
    fn put(&self, out: &mut [[u8; 4]], px: &[[f32; 4]]) {
        #[inline(always)]
        fn go(out: &mut [[u8; 4]], px: &[[f32; 4]], k: f32, f: impl Fn(f32, f32) -> f32) {
            for (o, s) in out.iter_mut().zip(px) {
                let a = s[3] * k;
                let c: [f32; 4] = std::array::from_fn(|i| { let b = o[i] as f32 * (1. / 255.); (b + (f(b, s[i]).clamp(0., 1.) - b) * a) * 255. + 0.5 });
                *o = [c[0] as i32 as u8, c[1] as i32 as u8, c[2] as i32 as u8, 255];
            }
        }
        let k = self.alpha;
        match self.blend {
            1 => go(out, px, k, |b, s| b * s), 2 => go(out, px, k, |b, s| 1. - (1. - b) * (1. - s)),
            3 => go(out, px, k, |b, s| if b < 0.5 { 2. * b * s } else { 1. - 2. * (1. - b) * (1. - s) }),
            4 => go(out, px, k, |b, s| b + s), 5 => go(out, px, k, |b, s| b.min(s)), 6 => go(out, px, k, |b, s| b.max(s)),
            7 => go(out, px, k, |b, s| (b - s).abs()), _ => go(out, px, k, |_, s| s),
        }
    }

    fn draw(&self, back: &mut [[u8; 4]], o: &Out) {
        let under;
        let tex: &Frame = match &self.tex { Some(t) => t, None => { under = Frame { w: o.w, h: o.h, px: back.to_vec() }; &under } };
        if let Some((l, t)) = self.exact.filter(|_| self.simple()) { return self.draw_exact(tex, l, t, back, o); }
        let (qx, qy) = (o.w as f64 / o.pw, o.h as f64 / o.ph);
        let r = self.blur * tex.h as f32 * 0.08;
        let soft = (r > 0.3).then(|| blurred(tex, self.opaque, r));
        let halo = (self.glow > 0.).then(|| blurred(tex, self.opaque, tex.h as f32 * 0.07));
        let img = soft.as_ref().unwrap_or(tex);
        let (sn, cs) = self.b.rot.sin_cos();
        let half = ((self.b.w / 2.).max(0.01), (self.b.h / 2.).max(0.01));
        let (lo, hi) = ([(self.crop[0] - 0.5) * 2. * half.0, (self.crop[2] - 0.5) * 2. * half.1], [(0.5 - self.crop[1]) * 2. * half.0, (0.5 - self.crop[3]) * 2. * half.1]);
        let mid = [(lo[0] + hi[0]) / 2., (lo[1] + hi[1]) / 2.];
        let bh = [((hi[0] - lo[0]) / 2.).max(0.), ((hi[1] - lo[1]) / 2.).max(0.)];
        if bh[0] <= 0. || bh[1] <= 0. { return; }
        let rad = self.radius * bh[0].min(bh[1]);
        // only visit the rows and columns the layer can touch
        let reach = (half.0 * cs.abs() + half.1 * sn.abs(), half.0 * sn.abs() + half.1 * cs.abs());
        let span = |c: f64, r: f64, q: f64, n: usize| (((c - r) * q - 1.).floor().clamp(0., n as f64) as usize, ((c + r) * q + 1.).ceil().clamp(0., n as f64) as usize);
        let ((x0, x1), (y0, y1)) = (span(self.b.cx, reach.0, qx, o.w), span(self.b.cy, reach.1, qy, o.h));
        if x0 >= x1 || y0 >= y1 { return; }
        let tap = (1.2 * o.pw.min(o.ph) / 1080. / half.0 / 2., 1.2 * o.pw.min(o.ph) / 1080. / half.1 / 2.); // same look at any preview size
        let (tx, ty) = (tap.0 as f32, tap.1 as f32);
        let ratio = tex.h as f32 / tex.w as f32;
        let warps = self.wave > 0. || self.pixel > 0.;
        let extras = self.split > 0. || halo.is_some() || self.sharpen > 0. || self.key.is_some();
        let (mid, bh, rad, q) = (mid.map(|v| v as f32), bh.map(|v| v as f32), rad as f32, qx as f32);
        let (kx, ky) = ((0.5 / half.0) as f32, (0.5 / half.1) as f32);
        let (sx, sy) = ((cs / qx) as f32, (-sn / qx) as f32); // one pixel to the right, on the clip
        back[y0 * o.w..y1 * o.w].par_chunks_mut(o.w).enumerate().for_each_init(|| vec![[0f32; 4]; x1 - x0], |buf, (n, row)| {
            let y = y0 + n;
            let py = (y as f64 + 0.5) / qy;
            let (dx, dy) = ((x0 as f64 + 0.5) / qx - self.b.cx, py - self.b.cy);
            let start = ((cs * dx + sn * dy) as f32, (cs * dy - sn * dx) as f32);
            for (i, out) in buf.iter_mut().enumerate() {
                *out = [0.; 4];
                let d = (start.0 + sx * i as f32, start.1 + sy * i as f32);
                let e = ((d.0 - mid[0]).abs() - bh[0] + rad, (d.1 - mid[1]).abs() - bh[1] + rad);
                let sd = if e.0 > 0. && e.1 > 0. { (e.0 * e.0 + e.1 * e.1).sqrt() } else { e.0.max(e.1) } - rad;
                let mut cov = (0.5 - sd * q).clamp(0., 1.);
                if cov <= 0. { continue; }
                if let Some((map, soft, u)) = &self.wipe {
                    let e = u * (1. + soft);
                    cov *= 1. - smooth(e - soft, e, map[y * o.w + x0 + i]);
                    if cov <= 0. { continue; }
                }
                let (u, v) = ((d.0 * kx + 0.5).clamp(0., 1.), (d.1 * ky + 0.5).clamp(0., 1.));
                let (mut su, mut sv) = (if self.flip.0 { 1. - u } else { u }, if self.flip.1 { 1. - v } else { v });
                if warps {
                    if self.wave > 0. {
                        let (a, b) = ((sv * 22. + self.t * 5.).sin(), (su * 18. + self.t * 4.).cos());
                        su = (su + a * self.wave * 0.025).clamp(0., 1.); sv = (sv + b * self.wave * 0.025).clamp(0., 1.);
                    }
                    if self.pixel > 0. {
                        let g = (self.pixel * self.pixel * 0.16).max(1. / tex.h as f32); // block height as a part of the picture
                        let gu = g * ratio;
                        su = (((su / gu).floor() + 0.5) * gu).min(1.); sv = (((sv / g).floor() + 0.5) * g).min(1.);
                    }
                }
                let mut c = sample(img, self.opaque, su, sv);
                if extras && c[3] > 0. {
                    if self.split > 0. { let s = self.split * 0.02; c[0] = sample(img, self.opaque, (su + s).min(1.), sv)[0]; c[2] = sample(img, self.opaque, (su - s).max(0.), sv)[2]; }
                    if let Some(h) = &halo {
                        let g = sample(h, self.opaque, su, sv);
                        let k = smooth(0.35, 0.9, luma([g[0], g[1], g[2]])) * self.glow * 0.9;
                        for i in 0..3 { c[i] = 1. - (1. - c[i]) * (1. - g[i] * k); }
                    }
                    if self.sharpen > 0. {
                        let n = [sample(tex, self.opaque, su + tx, sv), sample(tex, self.opaque, su - tx, sv), sample(tex, self.opaque, su, sv + ty), sample(tex, self.opaque, su, sv - ty)];
                        for i in 0..3 { let m = (n[0][i] + n[1][i] + n[2][i] + n[3][i]) / 4.; c[i] = (c[i] + (c[i] - m) * self.sharpen * 2.5).clamp(0., 1.); }
                    }
                    if let Some(k) = &self.key {
                        let rgb = [c[0], c[1], c[2]];
                        let cc = chroma(rgb);
                        c[3] *= smooth(k.sim, k.sim + k.soft + 0.001, (cc[0] - k.c[0]).hypot(cc[1] - k.c[1]));
                        let s = (cc[0] * k.dir[0] + cc[1] * k.dir[1]).max(0.) * k.spill;
                        if s > 0. {
                            let (b, r, y) = (cc[0] - k.dir[0] * s, cc[1] - k.dir[1] * s, luma(rgb));
                            c = [(y + 1.5748 * r).clamp(0., 1.), (y - 0.1873 * b - 0.4681 * r).clamp(0., 1.), (y + 1.8556 * b).clamp(0., 1.), c[3]];
                        }
                    }
                }
                c[3] *= cov;
                *out = c;
            }
            self.colour(buf, &Along { u: (start.0 * kx + 0.5, sx * kx), v: (start.1 * ky + 0.5, sy * ky), x: ((x0 as f32 + 0.5) / q, 1. / q), y: py as f32 }, o.ph as f32);
            self.put(&mut row[x0..x1], buf);
        });
    }
    /// One picture pixel per output pixel, which is most clips most of the time.
    fn draw_exact(&self, tex: &Frame, l: i64, t: i64, back: &mut [[u8; 4]], o: &Out) {
        let (x0, x1) = (l.clamp(0, o.w as i64) as usize, (l + tex.w as i64).clamp(0, o.w as i64) as usize);
        let (y0, y1) = (t.clamp(0, o.h as i64) as usize, (t + tex.h as i64).clamp(0, o.h as i64) as usize);
        if x0 >= x1 || y0 >= y1 { return; }
        let (qx, qy) = ((o.pw / o.w as f64) as f32, (o.ph / o.h as f64) as f32);
        let (plain, copies) = (self.plain(), self.copies());
        back[y0 * o.w..y1 * o.w].par_chunks_mut(o.w).with_min_len(8).enumerate().for_each_init(|| vec![[0f32; 4]; x1 - x0], |buf, (n, row)| {
            let mut sy = ((y0 + n) as i64 - t) as usize;
            let v = (sy as f32 + 0.5) / tex.h as f32;
            if self.flip.1 { sy = tex.h - 1 - sy; }
            let src = &tex.px[sy * tex.w..][..tex.w];
            let from = (x0 as i64 - l) as usize;
            let row = &mut row[x0..x1];
            if copies && !self.flip.0 { row.copy_from_slice(&src[from..][..row.len()]); return; }
            if plain && self.blend == 0 && !self.flip.0 {
                let k = (self.alpha * 256. + 0.5) as u32;
                for (o, s) in row.iter_mut().zip(&src[from..]) {
                    let a = if self.opaque { k * 255 } else { k * s[3] as u32 }; // 0..=65280
                    for i in 0..3 { o[i] = ((s[i] as u32 * a + o[i] as u32 * (65280 - a) + 32640) / 65280) as u8; }
                }
                return;
            }
            for (i, b) in buf.iter_mut().enumerate() {
                let x = from + i;
                let s = src[if self.flip.0 { tex.w - 1 - x } else { x }];
                *b = s.map(|v| v as f32 * (1. / 255.));
                if self.opaque { b[3] = 1.; }
            }
            let (u, x) = (1. / tex.w as f32, (x0 as f32 + 0.5) * qx);
            self.colour(buf, &Along { u: ((from as f32 + 0.5) * u, u), v: (v, 0.), x: (x, qx), y: ((y0 + n) as f32 + 0.5) * qy }, o.ph as f32);
            self.put(row, buf);
        });
    }
}

// ---------------------------------------------------------------- the compositor

struct Live { src: Source, path: String, used: u64 }
struct Still { frame: Option<Arc<Frame>>, opaque: bool, when: Option<SystemTime>, used: u64 }
/// Holds open files and finished pictures between frames. Use one for preview and another for export.
#[derive(Default)]
pub struct Compositor {
    live: HashMap<String, Live>,
    /// By path and size; size 0 is the original.
    stills: HashMap<(String, usize, usize), Still>,
    text: HashMap<String, (Arc<Block>, u64)>,
    cubes: Vec<(Adj, Arc<Cube>, u64)>,
    /// The last wipe's `reveal` for every pixel, with its shape and size.
    map: Option<(u8, usize, usize, Arc<Vec<f32>>)>,
    n: u64, last_t: f64,
}
const EDGE: u32 = 4096;

/// A line of text as a picture, with its size at scale 1. Used by the photo layers.
pub fn text_image(x: &Text, w: u32, h: u32, k: f64) -> (Arc<Frame>, f64, f64) { let b = block(&Project { w, h, ..Default::default() }, x, usize::MAX, k); (b.frame.clone(), b.w, b.h) }
fn shape_size(p: &Project, c: &Clip) -> (f64, f64) { let s = p.w.min(p.h) as f64 / 100.; c.shape.as_ref().map_or((1., 1.), |q| ((q.w * s).max(2.), (q.h * s).max(2.))) }

impl Compositor {
    pub fn new() -> Self { Self::default() }
    fn shape(&mut self, c: &Clip, w: usize, h: usize) -> Arc<Frame> {
        let Some(q) = &c.shape else { return Arc::new(Frame { w: 1, h: 1, px: vec![[0; 4]] }) };
        let id = (format!("shape {} {}", q.kind, q.color), w, h);
        if let Some(f) = self.stills.get_mut(&id).and_then(|s| { s.used = self.n; s.frame.clone() }) { return f; }
        let [r, g, b] = hex(&q.color);
        let (hw, hh) = (w as f32 / 2., h as f32 / 2.);
        let px = (0..w * h).into_par_iter().with_min_len(4096).map(|i| { let d = crate::layers::shape_dist(&q.kind, (i % w) as f32 + 0.5 - hw, (i / w) as f32 + 0.5 - hh, hw, hh); [r, g, b, ((d + 0.5).clamp(0., 1.) * 255. + 0.5) as u8] }).collect();
        let f = Arc::new(Frame { w, h, px });
        self.stills.insert(id, Still { frame: Some(f.clone()), opaque: false, when: None, used: self.n });
        f
    }

    /// Largest scale the clip reaches, so zooming with keyframes does not reopen the file.
    fn top_scale(c: &Clip, lt: f64) -> f64 { c.kf.get("scale").filter(|k| !k.is_empty()).map_or_else(|| c.val("scale", lt), |k| k.iter().fold(0., |m, k| k.v.max(m))) / 100. }
    /// Size to decode at: what the output needs, in coarse steps when scaled.
    fn wanted(p: &Project, c: &Clip, lt: f64, sw: f64, sh: f64, o: &Out) -> (usize, usize) {
        let f = fitted(p, c, sw, sh);
        let (w, h) = (sw * f * o.w as f64 / o.pw, sh * f * o.h as f64 / o.ph);
        let s = Self::top_scale(c, lt).max(0.01);
        let mut k = 2f64.powf((2. * s.log2() - 1e-6).ceil() / 2.).max(1. / 16.);
        if k > 1. { k = k.min((sw / w).max(1.)); }
        k = k.min(EDGE as f64 / w.max(h));
        (((w * k).round() as usize).max(1), ((h * k).round() as usize).max(1))
    }
    fn still(&mut self, path: &str, w: usize, h: usize) -> Option<(Arc<Frame>, bool)> {
        let when = std::fs::metadata(path).ok()?.modified().ok();
        let id = (path.to_string(), w, h);
        if let Some(s) = self.stills.get_mut(&id).filter(|s| s.when == when) { s.used = self.n; return s.frame.clone().map(|f| (f, s.opaque)); }
        let frame = if w == 0 { media::still(Path::new(path), EDGE).ok().map(Arc::new) } else { let (f, _) = self.still(path, 0, 0)?; Some(if (f.w, f.h) == (w, h) { f } else { Arc::new(media::resize(&f, w, h)) }) };
        let opaque = frame.as_ref().is_some_and(|f| f.px.par_iter().all(|p| p[3] == 255));
        self.stills.insert(id, Still { frame: frame.clone(), opaque, when, used: self.n });
        frame.map(|f| (f, opaque))
    }
    /// Size of a clip's own picture before it is fitted, in source pixels.
    fn natural(&mut self, p: &Project, c: &Clip) -> Option<(f64, f64)> {
        let m = p.media_of(c)?;
        if m.w > 0 && m.h > 0 { return Some((m.w as f64, m.h as f64)); }
        let m = media::probe(Path::new(&m.path)).ok()?;
        (m.w > 0).then_some((m.w as f64, m.h as f64))
    }
    fn block(&mut self, p: &Project, c: &Clip, lt: f64, k: f64) -> Option<Arc<Block>> {
        let x = c.text.as_ref()?;
        let show = typed(x, lt);
        let id = format!("{x:?} {show} {k} {} {}", p.w, p.h);
        let n = self.n;
        let e = self.text.entry(id).or_insert_with(|| (Arc::new(block(p, x, show, k)), n));
        e.1 = n;
        Some(e.0.clone())
    }
    fn cube(&mut self, a: Adj) -> Option<Arc<Cube>> {
        // vignette and grain are drawn separately; clarity, sharpen and denoise are not colour
        let a = Adj { vignette: 0., grain: 0., clarity: 0., sharpen: 0., denoise: 0., ..a };
        let none = Adj { shadow_hue: a.shadow_hue, high_hue: a.high_hue, ..Default::default() };
        if a == none { return None; }
        if let Some(e) = self.cubes.iter_mut().find(|e| e.0 == a) { e.2 = self.n; return Some(e.1.clone()); }
        let q = Arc::new(Cube::new(&a));
        self.cubes.push((a, q.clone(), self.n));
        Some(q)
    }
    fn map(&mut self, kind: u8, o: &Out) -> Arc<Vec<f32>> {
        if let Some(m) = self.map.as_ref().filter(|m| (m.0, m.1, m.2) == (kind, o.w, o.h)) { return m.3.clone(); }
        let (w, h, aspect) = (o.w, o.h, (o.pw / o.ph) as f32);
        let m = Arc::new((0..w * h).into_par_iter().with_min_len(4096).map(|i| reveal(kind, ((i % w) as f32 + 0.5) / w as f32, ((i / w) as f32 + 0.5) / h as f32, aspect)).collect::<Vec<f32>>());
        self.map = Some((kind, w, h, m.clone()));
        m
    }
    /// Where a clip sits at `lt` seconds into it, for handles on the preview. No transition offsets.
    pub fn bounds(&mut self, p: &Project, c: &Clip, lt: f64) -> Option<LayerBox> {
        let (w, h) = match c.kind { Kind::Text => { let b = self.block(p, c, f64::MAX, 1.)?; (b.w, b.h) } Kind::Shape => shape_size(p, c), Kind::Adjust => (1., 1.), Kind::Audio => return None, _ => self.natural(p, c)? };
        Some(layer_box(p, c, lt, w, h))
    }
    /// The open decoder for a video clip.
    fn source(&mut self, p: &Project, c: &Clip, lt: f64, size: (f64, f64), o: &Out) -> Option<&mut Source> {
        let path = &p.media_of(c)?.path;
        let (w, h) = Self::wanted(p, c, lt, size.0, size.1, o);
        let ok = self.live.get(&c.id).is_some_and(|l| &l.path == path && (l.src.w, l.src.h) == (w, h));
        if !ok {
            self.live.remove(&c.id); // ends the old decoder first
            let src = Source::open(Path::new(path), w, h).ok()?;
            self.live.insert(c.id.clone(), Live { src, path: path.clone(), used: self.n });
        }
        let l = self.live.get_mut(&c.id)?;
        l.used = self.n;
        Some(&mut l.src)
    }

    /// Draw the project at time `t`. Always opaque and always `w` x `h`.
    pub fn frame(&mut self, p: &Project, t: f64, w: usize, h: usize) -> Frame {
        self.n += 1;
        let o = Out { w: w.max(1), h: h.max(1), pw: p.w.max(1) as f64, ph: p.h.max(1) as f64 };
        let playing = t > self.last_t && t - self.last_t < 0.25;
        self.last_t = t;
        // Snap to the project's frames, so a playing preview and an export ask for the same moments.
        let t = (t * p.fps + 1e-3).floor().max(0.) / p.fps;
        let mut draws: Vec<Draw> = vec![];
        for l in p.layers_at(t) { self.layer(p, l, t, &o, &mut draws); }
        if playing { self.warm(p, t, &o); }
        let [r, g, b] = hex(&p.bg);
        let mut back = vec![[r, g, b, 255]; o.w * o.h];
        let first = draws.iter().rposition(|d| d.hides_all(&o)).unwrap_or(0);
        for d in &draws[first..] { d.draw(&mut back, &o); }
        let n = self.n;
        self.live.retain(|_, l| n - l.used < 45);
        self.stills.retain(|_, s| n - s.used < 300);
        self.text.retain(|_, e| n - e.1 < 60);
        self.cubes.retain(|e| n - e.2 < 60);
        Frame { w: o.w, h: o.h, px: back }
    }
    /// Start decoders for clips that are about to appear, so a cut does not stutter.
    fn warm(&mut self, p: &Project, t: f64, o: &Out) {
        let now: Vec<&str> = p.layers_at(t).iter().map(|l| l.clip.id.as_str()).collect();
        for l in p.layers_at(t + 0.7) {
            let c = l.clip;
            if c.kind != Kind::Video || now.contains(&c.id.as_str()) { continue; }
            let lead = p.trans_of(c).map_or(0., |x| x.2);
            let Some(size) = self.natural(p, c) else { continue };
            let at = p.src_time(c, l.lt.min(-lead).max(l.lt - 0.7));
            if let Some(s) = self.source(p, c, 0., size, o) { s.prime(at); }
        }
    }

    fn layer(&mut self, p: &Project, l: crate::model::Layer, t: f64, o: &Out, draws: &mut Vec<Draw>) {
        let (c, lt) = (l.clip, l.lt);
        let v = |k: &str| c.val(k, lt);
        let pc = |k: &str| (c.val(k, lt) / 100.) as f32;
        let (qx, qy) = (o.w as f64 / o.pw, o.h as f64 / o.ph);
        let out = l.tr.is_some_and(|t| !t.incoming);
        let mut alpha = v("opacity") / 100. * if out { 1. } else { c.fade_at(lt.clamp(0., (c.dur - 1e-6).max(0.))) };
        if alpha <= 0. { return; }

        let (tex, opaque, sw, sh) = match c.kind {
            Kind::Audio => return,
            Kind::Adjust => (None, true, 1., 1.),
            Kind::Shape => { let (w, h) = shape_size(p, c); let k = qx * Self::top_scale(c, lt).max(0.05); (Some(self.shape(c, ((w * k).ceil() as usize).clamp(1, 4096), ((h * k).ceil() as usize).clamp(1, 4096))), false, w, h) }
            Kind::Text => { let k = qx * Self::top_scale(c, lt); let Some(b) = self.block(p, c, lt, k) else { return }; (Some(b.frame.clone()), false, b.w, b.h) }
            _ => {
                let (Some(m), Some(size)) = (p.media_of(c), self.natural(p, c)) else { return };
                if m.kind == "image" || c.kind == Kind::Image {
                    let (w, h) = Self::wanted(p, c, lt, size.0, size.1, o);
                    let Some((f, op)) = self.still(&m.path, w, h) else { return };
                    (Some(f), op, size.0, size.1)
                } else {
                    if !Path::new(&m.path).exists() { self.live.remove(&c.id); return; }
                    // 0.3 of a frame in, which stays clear of the edges of 24, 25, 30, 50, 60 and 120 fps files
                    let at = p.src_time(c, lt + 0.3 / p.fps);
                    let Some(s) = self.source(p, c, lt, size, o) else { return };
                    (Some(s.get(at)), !s.alpha(), size.0, size.1)
                }
            }
        };
        let mut b = layer_box(p, c, lt, sw, sh);
        let (mut flash, mut wiped, mut xblur, mut split) = ([1f32, 1., 1., 0.], None, 0f64, v("rgb") / 100.);
        let mut still = b.rot == 0. && c.parent.is_none() && !["x", "y", "scale"].iter().any(|k| c.kf.contains_key(*k)); // may sit on whole pixels
        let shake = v("shake") / 100.;
        if shake > 0. {
            let n = |k: f64| (t * 31. + k * 9.).sin() * 0.6 + (t * 47. + k * 5.).sin() * 0.4;
            b.cx += n(1.) * shake * o.ph * 0.03; b.cy += n(2.) * shake * o.ph * 0.03; b.rot += n(3.) * shake * 0.015;
            still = false;
        }
        if let Some(x) = c.text.as_ref().filter(|x| c.kind == Kind::Text && x.anim_dur > 0. && lt < x.anim_dur) {
            let a = (lt / x.anim_dur).clamp(0., 1.);
            let e = 1. - (1. - a).powi(3);
            match x.anim.as_str() {
                "fade" => alpha *= a,
                "up" => { alpha *= a; b.cy += (1. - e) * o.ph * 0.06; still = false; }
                "left" => { alpha *= a; b.cx -= (1. - e) * o.pw * 0.1; still = false; }
                "pop" => { let z = (e * (1. + 0.25 * (a * std::f64::consts::PI).sin())).max(0.001); b.w *= z; b.h *= z; alpha *= (a * 4.).min(1.); still = false; }
                _ => {}
            }
        }
        if let Some(r) = l.tr {
            let (x, inc) = (r.u, r.incoming);
            let pi = std::f64::consts::PI;
            let late = if inc { x < 0.5 && !r.solo } else { x >= 0.5 }; // hard switch halfway
            let h = if !inc { x * 2. } else if r.solo { 1. - x } else { 2. - x * 2. };
            let e = x * x * (3. - 2. * x);
            let part = |a: f64, d: f64| ((x - a) / d).clamp(0., 1.);
            if let Some((k, soft)) = wipe(r.kind) { if inc { wiped = Some((self.map(k, o), soft, x as f32)); } }
            else if let Some((dx, dy)) = way(r.kind) {
                let whip = r.kind == "whip";
                let s = if !whip { e } else if x < 0.5 { 4. * x.powi(3) } else { 1. - (2. - 2. * x).powi(3) / 2. };
                if whip { xblur = (x * pi).sin() * 0.45; }
                if inc || !r.kind.starts_with("slide") { let m = if inc { 1. - s } else { -s }; b.cx += dx * m * o.pw; b.cy += dy * m * o.ph; }
            } else { match r.kind {
                "dissolve" => if inc { alpha *= x; },
                "dip" | "flash" | "burn" => {
                    if late { return; }
                    let h = h as f32;
                    flash = match r.kind { "dip" => [0., 0., 0., h], "flash" => [1., 1., 1., h], _ => [1., 0.62 + 0.3 * h, 0.25 + 0.5 * h * h, h.powf(1.6)] };
                }
                "zoom" | "zoomo" => {
                    let z = match (r.kind, inc) { ("zoom", true) => 0.7 + 0.3 * e, ("zoom", false) => 1. + 0.8 * e, (_, true) => 1.8 - 0.8 * e, _ => 1. - 0.3 * e };
                    b.w *= z; b.h *= z; still = false;
                    if inc { alpha *= part(0.25, 0.5); }
                }
                "spin" => {
                    let z = if inc { 0.4 + 0.6 * e } else { 1. - 0.6 * e };
                    b.w *= z; b.h *= z; b.rot += (if inc { e - 1. } else { e }) * pi; still = false;
                    alpha *= if inc { part(0.3, 0.4) } else { 1. - part(0.6, 0.3) };
                }
                "glitch" => {
                    if late { return; }
                    let a = (x * pi).sin();
                    let n = (((t * 18.).floor() * 12.9).sin() * 43758.5).rem_euclid(1.) - 0.5;
                    split = split.max(a); b.cx += n * a * o.pw * 0.12;
                    if n.abs() > 0.3 { flash = [1., 1., 1., a as f32 * 0.25]; }
                }
                "blurx" => { xblur = (x * pi).sin() * 0.6; if inc { alpha *= part(0.3, 0.4); } }
                _ => {}
            } }
        }
        if alpha <= 0. { return; }

        let mut exact = None;
        if c.kind == Kind::Adjust { exact = Some((0, 0)); }
        else if let Some(f) = tex.as_ref().filter(|f| still && (b.w * qx - f.w as f64).abs() < 0.75 && (b.h * qy - f.h as f64).abs() < 0.75) {
            let (x, y) = (((b.cx - b.w / 2.) * qx).round(), ((b.cy - b.h / 2.) * qy).round());
            exact = Some((x as i64, y as i64));
            (b.w, b.h) = (f.w as f64 / qx, f.h as f64 / qy);
            (b.cx, b.cy) = (x / qx + b.w / 2., y / qy + b.h / 2.);
        }
        let a = c.adj(lt);
        let (vignette, grain) = (a.vignette, a.grain.max(0.));
        let copied = c.grade.as_ref().map_or(0., |g| g.sharpen / 100.);
        let d = Draw {
            tex, opaque, b, exact, crop: ["cropL", "cropR", "cropT", "cropB"].map(|k| v(k) / 100.), radius: v("radius") / 100., flip: (c.flip_h, c.flip_v),
            alpha: alpha.min(1.) as f32, gain: 1., flash, wipe: wiped, blend: BLENDS.iter().position(|b| *b == c.blend).unwrap_or(0),
            cube: self.cube(a), vignette, grain, seed: (t * 24.).floor() as u32 % 97,
            key: c.key.as_ref().map(|k| {
                let k = chroma(hex(k).map(|v| v as f32 / 255.));
                let n = k[0].hypot(k[1]).max(1e-5);
                Key { c: k, dir: [k[0] / n, k[1] / n], sim: pc("keySim") * 0.45, soft: pc("keySoft") * 0.4, spill: pc("keySpill") }
            }),
            blur: pc("blur") + xblur as f32, sharpen: pc("sharpen") + copied, glow: pc("glow"), split: split as f32, pixel: pc("pixel"), wave: pc("wave"), scan: pc("scan"), poster: pc("poster"), invert: pc("invert"),
            t: t as f32, step: (o.ph / o.h as f64) as f32,
        };
        if c.fit == "blur" && matches!(c.kind, Kind::Video | Kind::Image) {
            let z = (o.pw / sw).max(o.ph / sh) * 1.05;
            let bg = LayerBox { cx: d.b.cx - o.pw * v("x") / 100., cy: d.b.cy - o.ph * v("y") / 100., w: sw * z, h: sh * z, rot: 0. };
            draws.push(Draw { tex: d.tex.clone(), b: bg, exact: None, crop: [0.; 4], radius: 0., key: None, blur: 0.7, gain: 0.7, sharpen: 0., glow: 0., ..d.clone() });
        }
        draws.push(d);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::media::tests::{counted, dir, make, number};
    use crate::model::{Key as Kf, PROPS, TEXT_ANIMS, TRANSITIONS, Trans};

    pub fn project(files: &[&Path]) -> Project {
        let mut p = Project { w: 1920, h: 1080, ..Default::default() };
        for (i, f) in files.iter().enumerate() { let mut m = media::probe(f).unwrap(); m.id = format!("m{i}"); p.media.push(m); }
        p
    }
    pub fn add(p: &mut Project, track: &str, m: usize, start: f64, dur: f64) -> usize {
        let kind = if p.media[m].kind == "image" { Kind::Image } else { Kind::Video };
        p.clips.push(Clip { track: track.into(), kind, media: Some(format!("m{m}")), start, dur, ..Default::default() });
        p.clips.len() - 1
    }
    pub fn words(p: &mut Project, s: &str) -> usize {
        p.clips.push(Clip { track: "t1".into(), kind: Kind::Text, text: Some(Text { s: s.into(), ..Default::default() }), dur: 4., ..Default::default() });
        p.clips.len() - 1
    }
    fn flat(name: &str, c: [u8; 4], w: u32, h: u32) -> std::path::PathBuf { let p = dir().join(name); image::RgbaImage::from_pixel(w, h, image::Rgba(c)).save(&p).unwrap(); p }
    fn at(f: &Frame, x: f64, y: f64) -> [i32; 3] { let p = f.px[(y * f.h as f64) as usize * f.w + (x * f.w as f64) as usize]; [p[0] as i32, p[1] as i32, p[2] as i32] }
    fn near(a: [i32; 3], b: [i32; 3], d: i32) -> bool { (0..3).all(|i| (a[i] - b[i]).abs() <= d) }
    fn save(f: &Frame, name: &str) { if let Some(d) = std::env::var_os("COFFEE_SHOTS") { image::RgbaImage::from_raw(f.w as u32, f.h as u32, f.px.as_flattened().to_vec()).unwrap().save(Path::new(&d).join(name)).unwrap(); } }

    #[test]
    fn shapes_follow_their_parent() {
        let mut p = Project { w: 200, h: 100, ..Default::default() };
        let s = |id: &str, track: &str, color: &str| Clip { id: id.into(), kind: Kind::Shape, track: track.into(), shape: Some(crate::model::Shape { kind: "rect".into(), w: 20., h: 20., color: color.into() }), ..Default::default() };
        p.clips = vec![s("mum", "v1", "#ff0000"), s("kid", "v2", "#00ff00")];
        p.clips[1].p.insert("x".into(), 20.); p.clips[1].parent = Some("mum".into());
        p.clips[0].p.insert("rot".into(), 90.);
        let f = Compositor::new().frame(&p, 0., 200, 100);
        assert!(near(at(&f, 0.5, 0.5), [255, 0, 0], 2) && near(at(&f, 0.5, 0.9), [0, 255, 0], 2), "a quarter turn swings the child from the right to below");
        p.clips[0].parent = Some("kid".into());
        Compositor::new().frame(&p, 0., 200, 100); // a loop must not hang
    }
    #[test]
    fn preview_and_export_show_the_same_frame() {
        let (a, b) = (counted("n24.mkv", "24", 7, "-g 100"), counted("n60.mp4", "60", 4, "-g 90"));
        for (file, rate) in [(&a, 24.), (&b, 60.)] { for speed in [1f64, 2.5, 0.4] {
            let mut p = project(&[file]);
            let i = add(&mut p, "v1", 0, 0.5, 1.4 / speed.max(1.));
            p.clips[i].src = 0.77; p.clips[i].speed = speed;
            let n = (p.duration() * p.fps).round() as usize;
            let mut run = Compositor::new();
            let straight: Vec<usize> = (0..n).map(|i| number(&run.frame(&p, i as f64 / p.fps, 1280, 720))).collect();
            let mut jump = Compositor::new();
            for k in 0..n { // out of order, small, and at untidy times inside the frame
                let i = k * 17 % n;
                let t = (i as f64 + [0., 0.4, 0.95][k % 3]) / p.fps;
                assert_eq!(number(&jump.frame(&p, t, 480, 270)), straight[i], "frame {i} at speed {speed}");
            }
            for i in 15..n { // and it is the right one
                let want = ((0.77 + ((i as f64 + 0.3) / 30. - 0.5) * speed) * rate + 1e-6).floor() as usize % 256;
                assert_eq!(straight[i], want, "frame {i} speed {speed} rate {rate}");
            }
        } }
    }
    #[test]
    fn cube_matches_the_exact_colours() {
        for (id, _, look) in grade::LOOKS.iter() {
            let a = Adj { vignette: 0., grain: 0., exposure: 0.4, highlights: -40., shadows: 40., ..look.clone() };
            let (p, q) = (Prep::new(&a), Cube::new(&a));
            let (mut sum, mut top, mut n) = (0., 0f32, 0);
            for r in (0..256).step_by(9) { for g in (0..256).step_by(9) { for b in (0..256).step_by(9) {
                let s = [r, g, b].map(|v| v as f32 / 255.);
                let l = [r, g, b].map(|v| grade::LIN8[v]);
                let (x, y) = (p.px(l, luma(l)), q.at([s[0], s[1], s[2], 1.]));
                for i in 0..3 { let d = (x[i] - y[i]).abs() * 255.; sum += d; top = top.max(d); n += 1; }
            } } }
            println!("{id}: mean {:.2} worst {top:.1}", sum / n as f32);
            assert!(sum / (n as f32) < 0.8 && top < 14., "{id}");
        }
    }
    #[test]
    fn layout() {
        let red = flat("red.png", [200, 30, 40, 255], 400, 400);
        let mut p = project(&[&red]);
        p.bg = "#102030".into();
        let i = add(&mut p, "v1", 0, 0., 4.);
        let mut c = Compositor::new();
        let (r, bg) = ([200, 30, 40], [16, 32, 48]);
        let f = c.frame(&p, 1., 960, 540);
        assert!(at(&f, 0.5, 0.5) == r && at(&f, 0.1, 0.5) == bg && at(&f, 0.23, 0.01) == r);
        p.clips[i].fit = "fill".into();
        assert_eq!(at(&c.frame(&p, 1., 960, 540), 0.01, 0.01), r);
        p.clips[i].fit = "blur".into();
        assert!(near(at(&c.frame(&p, 1., 960, 540), 0.05, 0.5), r.map(|v| (v as f64 * 0.7) as i32), 2));
        p.clips[i].fit = "fit".into();
        p.set_val(&p.clips[i].id.clone(), "cropL", 50., 0.);
        let f = c.frame(&p, 1., 960, 540);
        assert!(at(&f, 0.45, 0.5) == bg && at(&f, 0.55, 0.5) == r);
        p.clips[i].p.clear(); p.clips[i].p.insert("radius".into(), 100.);
        let f = c.frame(&p, 1., 960, 540);
        assert!(at(&f, 0.24, 0.03) == bg && at(&f, 0.5, 0.02) == r);
        p.clips[i].p.clear(); p.clips[i].p.insert("rot".into(), 45.); p.clips[i].p.insert("scale".into(), 50.);
        let f = c.frame(&p, 1., 960, 540);
        assert!(at(&f, 0.5, 0.18) == r && at(&f, 0.62, 0.28) == bg);
        p.clips[i].p.clear(); p.clips[i].p.insert("opacity".into(), 50.);
        assert!(near(at(&c.frame(&p, 1., 960, 540), 0.5, 0.5), [108, 31, 44], 1));
        p.clips[i].p.clear(); p.media[0].path = "/gone.png".into();
        assert_eq!(at(&c.frame(&p, 1., 960, 540), 0.5, 0.5), bg);
        p.media[0].path = "/gone.mp4".into(); p.media[0].kind = "video".into(); p.clips[i].kind = Kind::Video;
        assert_eq!(at(&c.frame(&p, 1., 960, 540), 0.5, 0.5), bg);
    }
    #[test]
    fn blends_key_and_adjust() {
        let (a, b, g) = (flat("a.png", [100, 150, 200, 255], 192, 108), flat("b.png", [200, 60, 120, 255], 192, 108), flat("g.png", [0, 220, 40, 255], 192, 108));
        let mut p = project(&[&a, &b, &g]);
        add(&mut p, "v1", 0, 0., 4.);
        let i = add(&mut p, "v2", 1, 0., 4.);
        let mut c = Compositor::new();
        for (name, want) in BLENDS.iter().zip([[200, 60, 120], [78, 35, 94], [222, 175, 226], [157, 94, 197], [255, 210, 255], [100, 60, 120], [200, 150, 200], [100, 90, 80]]) {
            p.clips[i].blend = name.to_string();
            let got = at(&c.frame(&p, 1., 480, 270), 0.5, 0.5);
            assert!(near(got, want, 2), "{name}: {got:?} not {want:?}");
        }
        p.clips[i].blend = "normal".into(); p.clips[i].media = Some("m2".into()); p.clips[i].key = Some("#00dc28".into());
        assert!(near(at(&c.frame(&p, 1., 480, 270), 0.5, 0.5), [100, 150, 200], 1));
        p.clips[i].media = Some("m1".into());
        assert!(near(at(&c.frame(&p, 1., 480, 270), 0.5, 0.5), [200, 60, 120], 2), "key must leave other colours alone");
        p.clips[i].key = None; p.clips[i].kind = Kind::Adjust; p.clips[i].media = None;
        assert!(near(at(&c.frame(&p, 1., 480, 270), 0.5, 0.5), [100, 150, 200], 0));
        p.clips[i].p.insert("saturation".into(), -100.);
        let v = at(&c.frame(&p, 1., 480, 270), 0.5, 0.5);
        assert!((v[0] - v[2]).abs() < 4 && (v[0] - 145).abs() < 12, "{v:?}");
    }
    #[test]
    fn every_transition_starts_and_ends_clean() {
        let (a, b) = (flat("a.png", [100, 150, 200, 255], 192, 108), flat("b.png", [200, 60, 120, 255], 192, 108));
        let mut p = project(&[&a, &b]);
        add(&mut p, "v1", 0, 0., 4.);
        let i = add(&mut p, "v1", 1, 4., 4.);
        let mut c = Compositor::new();
        let mut sheet = Frame { w: 8 * 160, h: 4 * 90, px: vec![[0; 4]; 1280 * 360] };
        for (n, (k, _)) in TRANSITIONS.iter().enumerate() {
            p.clips[i].tr = Some(Trans { kind: k.to_string(), dur: 2., align: String::new() });
            let f = c.frame(&p, 4., 480, 270);
            assert!([(0.5, 0.5), (0.2, 0.3), (0.8, 0.7)].iter().all(|q| near(at(&f, q.0, q.1), if *k == "none" { [200, 60, 120] } else { [100, 150, 200] }, 3)), "{k} start {:?}", at(&f, 0.5, 0.5));
            let f = c.frame(&p, 5.98, 480, 270);
            let got = [(0.5, 0.5), (0.2, 0.3), (0.8, 0.7)].map(|q| at(&f, q.0, q.1));
            assert!(got.iter().all(|g| near(*g, [200, 60, 120], 9)), "{k} end {got:?}");
            let f = c.frame(&p, 4.8, 160, 90);
            for y in 0..90 { let o = (n / 8 * 90 + y) * 1280 + n % 8 * 160; sheet.px[o..o + 160].copy_from_slice(&f.px[y * 160..][..160]); }
        }
        save(&sheet, "transitions.png");
    }
    #[test]
    fn effects_look_the_same_at_any_size() {
        let v = make("bars.mp4", "-f lavfi -i testsrc2=s=1280x720:r=30:d=3 -pix_fmt yuv420p");
        let mut p = project(&[&v]);
        let i = add(&mut p, "v1", 0, 0., 3.);
        let t = words(&mut p, "Сайн уу, Өвөр Үүд\nHello");
        let (mut a, mut b) = (Compositor::new(), Compositor::new());
        for (key, _, lo, hi, def) in PROPS { for v in [*lo, *hi] {
            if v == *def { continue; }
            p.clips[i].key = key.starts_with("key").then(|| "#00ff00".into());
            for j in [i, t] { p.clips[j].p.clear(); p.clips[j].p.insert(key.to_string(), v); }
            let (s, l) = (a.frame(&p, 1., 480, 270), b.frame(&p, 1., 1440, 810));
            assert!(s.px.iter().all(|p| p[3] == 255));
            let mut d = 0f64;
            for y in 0..270 { for x in 0..480 { for c in 0..3 {
                let m: u32 = (0..9).map(|k| l.px[(y * 3 + k / 3) * 1440 + x * 3 + k % 3][c] as u32).sum();
                d += (m as f64 / 9. - s.px[y * 480 + x][c] as f64).abs();
            } } }
            let d = d / (480. * 270. * 3.);
            println!("{key} {v}: {d:.2}");
            if v == *hi { save(&s, &format!("fx-{key}.png")); }
            assert!(d < if matches!(*key, "grain" | "wave" | "exposure" | "poster" | "contrast" | "pixel") { 16. } else { 5. }, "{key} {v} differs by {d}");
        } }
    }
    #[test]
    fn text_draws_every_alphabet_and_animation() {
        for f in crate::model::FONTS { for c in "AzЖяӨөҮү₮".chars() { let x = Text { font: f.to_string(), ..Default::default() }; assert!(font_for(&x, c).glyph_id(c).0 != 0, "{f} {c}"); if font(f, 700.).glyph_id(c).0 == 0 { println!("{f} borrows {c}"); } } }
        let mut p = Project::default();
        let i = words(&mut p, "Өглөөний мэнд Үүрээ\nsecond line");
        let mut c = Compositor::new();
        let ink = |f: &Frame| f.px.iter().filter(|p| p[0] > 200).count();
        let full = ink(&c.frame(&p, 2., 960, 540));
        assert!(full > 2000);
        for (k, _) in TEXT_ANIMS {
            p.clips[i].text.as_mut().unwrap().anim = k.to_string();
            let (a, z) = (ink(&c.frame(&p, 0.1, 960, 540)), ink(&c.frame(&p, 2., 960, 540)));
            assert!(z == full && (*k == "none" || a < full), "{k}: {a} {z}");
        }
        let x = p.clips[i].text.as_mut().unwrap();
        (x.anim, x.outline, x.align, x.italic, x.color, x.font) = ("none".into(), 12., "right".into(), true, "#ffcc00".into(), "Playfair Display".into());
        p.bg = "#5577aa".into();
        save(&c.frame(&p, 2., 960, 540), "text-outline.png");
        let x = p.clips[i].text.as_mut().unwrap();
        (x.boxed, x.outline, x.align, x.font) = (true, 0., "left".into(), "Caveat".into());
        save(&c.frame(&p, 2., 960, 540), "text-box.png");
        p.clips[i].text.as_mut().unwrap().s = "\n \n".into();
        c.frame(&p, 2., 960, 540);
        p.clips[i].text.as_mut().unwrap().s = "long ".repeat(40);
        let b = c.bounds(&p, &p.clips[i].clone(), 0.).unwrap();
        assert!(b.w < 1920. && b.h > 400.);
    }
    #[test]
    fn outline_is_round() {
        let (w, h) = (41, 31);
        let mut m = vec![[0f32]; w * h];
        m[15 * w + 20] = [1.];
        let d = distance(&m, w, h);
        for y in 0..h { for x in 0..w { assert!((d[y * w + x].sqrt() - (x as f32 - 20.).hypot(y as f32 - 15.)).abs() < 1e-3); } }
    }
    #[test]
    fn zooming_keeps_one_decoder() {
        let v = counted("n30.mp4", "30", 7, "-g 60");
        let mut p = project(&[&v]);
        let i = add(&mut p, "v1", 0, 0., 3.);
        p.clips[i].kf.insert("scale".into(), vec![Kf { t: 0., v: 100., lin: false, ease: String::new() }, Kf { t: 2., v: 180., lin: false, ease: String::new() }]);
        let mut c = Compositor::new();
        for k in 0..20 { c.frame(&p, k as f64 / 10., 480, 270); assert_eq!(c.live.len(), 1); assert_eq!(c.live.values().next().unwrap().src.w, 480); }
    }

    /// `cargo test --release --lib speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn speed() {
        let v = make("hd.mp4", "-f lavfi -i testsrc2=s=1920x1080:r=30:d=12 -vf noise=alls=3:allf=t -c:v libx264 -preset fast -crf 23 -pix_fmt yuv420p");
        let run = |name: &str, p: &Project, from: f64, n: usize| {
            let mut c = Compositor::new();
            c.frame(p, from, 960, 540);
            let s = std::time::Instant::now();
            for i in 1..=n { c.frame(p, from + i as f64 / 30., 960, 540); }
            let all = s.elapsed().as_secs_f64() / n as f64;
            // the same moment again: decoding is done, so this is drawing alone
            // best of many, since other programs only ever make it slower
            let draw = (0..80).map(|_| { let s = std::time::Instant::now(); c.frame(p, from + n as f64 / 60., 960, 540); s.elapsed().as_secs_f64() }).fold(1., f64::min);
            println!("{name}: {:.0} fps with decoding, {:.1} ms to draw", 1. / all, draw * 1e3);
        };
        let mut p = project(&[&v, &v]);
        let i = add(&mut p, "v1", 0, 0., 6.);
        run("plain", &p, 0., 120);
        p.clips[i].look = "blockm".into(); p.clips[i].p.insert("exposure".into(), 0.3);
        let t = words(&mut p, "Сайн уу Монгол"); p.clips[t].dur = 6.;
        run("graded + text", &p, 0., 120);
        p.clips[i].p.insert("glow".into(), 40.);
        run("graded + text + glow", &p, 0., 30);
        p.clips[i].p.insert("sharpen".into(), 30.);
        run("graded + text + glow + sharpen", &p, 0., 120);
        let mut p = project(&[&v, &v]);
        add(&mut p, "v1", 0, 0., 4.);
        let i = add(&mut p, "v1", 1, 4., 6.);
        for k in ["dissolve", "wipe", "push", "zoom", "ink", "blurx"] { p.clips[i].tr = Some(Trans { kind: k.into(), dur: 2., align: String::new() }); run(k, &p, 4., 58); }
        let mut p = project(&[&v, &v, &v]);
        for (n, t) in ["v1", "v2", "t1"].iter().enumerate() { let i = add(&mut p, t, n, 0., 6.); if n > 0 { p.clips[i].p.insert("scale".into(), 40.); p.clips[i].p.insert("x".into(), 25. * n as f64 - 40.); } }
        run("three videos at once", &p, 0., 90);
    }
}
