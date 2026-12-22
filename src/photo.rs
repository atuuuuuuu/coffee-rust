//! The photo editor's engine: open a picture, describe an edit, render any part of it at any size.
//! Order of work: rotate by quarter turns, flip what is then on screen, straighten, crop.
//! Heals and masks are stored in source coordinates so they stay on the picture.
use crate::grade::{self, Adj, LIN8, LUMA, Prep, to_lin};
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

type Rgb = [f32; 3];

pub struct Img { pub w: usize, pub h: usize, pub px: Vec<Rgb> }
pub struct Photo { pub path: PathBuf, pub levels: Vec<Img>, pub camera: String }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaskKind { #[default] Radial, Linear }
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mask { pub kind: MaskKind, pub a: [f32; 2], pub b: [f32; 2], pub feather: f32, pub invert: bool, pub adj: Adj }
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Heal { pub at: [f32; 2], pub from: [f32; 2], pub r: f32 }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Edit {
    pub adj: Adj, pub look: String, pub look_amt: f32, pub rot90: u8, pub flip_h: bool, pub flip_v: bool,
    pub angle: f32, pub crop: [f32; 4], pub masks: Vec<Mask>, pub heals: Vec<Heal>,
    /// Bottom layer first.
    pub layers: Vec<crate::layers::Layer>,
}
impl Default for Edit {
    fn default() -> Self {
        Edit { adj: Adj::default(), look: "none".into(), look_amt: 100.0, rot90: 0, flip_h: false, flip_v: false, angle: 0.0, crop: [0.0, 0.0, 1.0, 1.0], masks: vec![], heals: vec![], layers: vec![] }
    }
}

impl Img {
    pub fn half(&self) -> Img {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        let mut px = vec![[0.0; 3]; w * h];
        px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let (y0, y1) = ((2 * y).min(self.h - 1) * self.w, (2 * y + 1).min(self.h - 1) * self.w);
            for (x, o) in row.iter_mut().enumerate() {
                let (x0, x1) = ((2 * x).min(self.w - 1), (2 * x + 1).min(self.w - 1));
                for c in 0..3 { o[c] = 0.25 * (self.px[y0 + x0][c] + self.px[y0 + x1][c] + self.px[y1 + x0][c] + self.px[y1 + x1][c]); }
            }
        });
        Img { w, h, px }
    }
    /// Bilinear sample at 0..1 coordinates, clamped to the edge.
    fn at(&self, u: f32, v: f32) -> Rgb {
        let x = (u * self.w as f32 - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (v * self.h as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (a, b, c, d) = (self.px[y0 * self.w + x0], self.px[y0 * self.w + x1], self.px[y1 * self.w + x0], self.px[y1 * self.w + x1]);
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * fx;
            top + (c[i] + (d[i] - c[i]) * fx - top) * fy
        })
    }
}

// ---- loading ----

const RAW_EXTS: &[&str] = &["dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "srw", "erf", "mrw", "mos", "iiq", "3fr", "fff", "dcr", "kdc", "mef"];
pub const EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "tif", "tiff", "bmp", "gif", "heic", "heif",
    "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "srw", "erf", "mrw", "mos", "iiq", "3fr", "fff", "dcr", "kdc", "mef",
];
fn ext(p: &Path) -> String { p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase() }
pub fn is_raw(p: &Path) -> bool { RAW_EXTS.contains(&ext(p).as_str()) }

pub fn load(path: &Path) -> Result<Photo, String> {
    if !path.is_file() { return Err("That file could not be found.".into()); }
    let (img, camera) = if is_raw(path) {
        std::panic::catch_unwind(|| load_raw(path)).map_err(|_| "This RAW file could not be read. It may be damaged or from an unsupported camera.".to_string())??
    } else if matches!(ext(path).as_str(), "heic" | "heif") {
        (load_heic(path)?, String::new())
    } else {
        (load_plain(path)?, String::new())
    };
    if img.w == 0 || img.h == 0 { return Err("This picture is empty.".into()); }
    let mut levels = vec![img];
    while let Some(l) = levels.last().filter(|l| l.w.max(l.h) > 1024) { let next = l.half(); levels.push(next); }
    Ok(Photo { path: path.to_path_buf(), levels, camera })
}

fn load_plain(path: &Path) -> Result<Img, String> {
    let bad = |e: image::ImageError| format!("This picture could not be opened: {e}");
    let reader = ImageReader::open(path).and_then(|r| r.with_guessed_format()).map_err(|e| format!("This file could not be read: {e}"))?;
    let mut dec = reader.into_decoder().map_err(bad)?;
    let turn = dec.orientation().ok();
    let mut d = DynamicImage::from_decoder(dec).map_err(bad)?;
    if let Some(o) = turn { d.apply_orientation(o); }
    Ok(to_linear(d))
}

/// Transparent areas are laid over white.
fn to_linear(d: DynamicImage) -> Img {
    let (w, h) = (d.width() as usize, d.height() as usize);
    let color = d.color();
    let deep = color.bytes_per_pixel() / color.channel_count() > 1;
    let px = if !deep && !color.has_alpha() {
        d.into_rgb8().as_raw().par_chunks_exact(3).map(|p| [LIN8[p[0] as usize], LIN8[p[1] as usize], LIN8[p[2] as usize]]).collect()
    } else {
        d.into_rgba16().as_raw().par_chunks_exact(4).map(|p| {
            let a = p[3] as f32 / 65535.0;
            std::array::from_fn(|i| to_lin(p[i] as f32 / 65535.0) * a + (1.0 - a))
        }).collect()
    };
    Img { w, h, px }
}

fn load_heic(path: &Path) -> Result<Img, String> {
    let tmp = std::env::temp_dir().join(format!("coffee-heic-{}-{}.png", std::process::id(), crate::model::uid()));
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("sips");
        c.args(["-s", "format", "png"]).arg(path).arg("--out").arg(&tmp);
        c
    } else {
        let mut c = std::process::Command::new(crate::media::ffmpeg());
        c.args(["-v", "error", "-y", "-i"]).arg(path).args(["-frames:v", "1"]).arg(&tmp);
        c
    };
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // no console window
    let out = cmd.output().map_err(|e| format!("HEIC pictures need a converter that could not be started: {e}"));
    let img = out.and_then(|o| if o.status.success() { load_plain(&tmp) } else { Err("This HEIC picture could not be converted.".into()) });
    let _ = std::fs::remove_file(&tmp);
    img
}

fn load_raw(path: &Path) -> Result<(Img, String), String> {
    use rawler::decoders::{Orientation, RawDecodeParams};
    use rawler::imgop::develop::{Intermediate, ProcessingStep as S, RawDevelop};
    let bad = |e: rawler::RawlerError| format!("This RAW file could not be read: {e}");
    let src = rawler::rawsource::RawSource::new(path).map_err(|e| format!("This file could not be read: {e}"))?;
    let dec = rawler::get_decoder(&src).map_err(bad)?;
    let params = RawDecodeParams::default();
    let raw = dec.raw_image(&src, &params, false).map_err(bad)?;
    let meta = dec.raw_metadata(&src, &params).map_err(bad)?;
    // Without SRgb, Calibrate leaves linear light in sRGB primaries.
    let steps = [S::Rescale, S::Demosaic, S::FujiRotate, S::CropActiveArea, S::WhiteBalance, S::Calibrate, S::CropDefault];
    let (w, h, px): (usize, usize, Vec<Rgb>) = match RawDevelop::new_with(&steps).develop_intermediate(&raw).map_err(bad)? {
        Intermediate::ThreeColor(p) => (p.width, p.height, p.data),
        Intermediate::Monochrome(p) => (p.width, p.height, p.data.iter().map(|&v| [v; 3]).collect()),
        Intermediate::FourColor(_) => return Err("This camera's four-colour sensor is not supported.".into()),
    };
    let mut img = Img { w, h, px };
    baseline(&mut img);
    let turn = meta.exif.orientation.map(Orientation::from_u16).unwrap_or(raw.orientation);
    let camera = format!("{} {}", raw.clean_make, raw.clean_model).trim().to_string();
    Ok((orient(img, turn.to_flips()), camera))
}

/// Sensor data usually looks dark next to the camera's own JPEG, so lift it when the median is low.
fn baseline(img: &mut Img) {
    let mut s: Vec<f32> = img.px.iter().step_by((img.px.len() / 20_000).max(1)).map(|&c| luma(c)).collect();
    if s.is_empty() { return; }
    let mid = s.len() / 2;
    let median = *s.select_nth_unstable_by(mid, f32::total_cmp).1;
    let gain = (0.11 / median.max(1e-4)).clamp(1.0, 2.5);
    if gain <= 1.0 { return; }
    // the shoulder keeps lifted highlights below white, so they are not lost
    let roll = |v: f32| if v > 0.7 { 0.7 + 0.45 * (1.0 - (-(v - 0.7) / 0.45).exp()) } else { v };
    img.px.par_iter_mut().for_each(|c| *c = c.map(|v| roll(v * gain)));
}

/// `flips` as rawler gives them: flip first, then transpose.
fn orient(img: Img, (swap, fh, fv): (bool, bool, bool)) -> Img {
    if !swap && !fh && !fv { return img; }
    let (w, h) = if swap { (img.h, img.w) } else { (img.w, img.h) };
    let mut px = vec![[0.0; 3]; w * h];
    px.par_chunks_mut(w.max(1)).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let (mut sx, mut sy) = if swap { (y, x) } else { (x, y) };
            if fh { sx = img.w - 1 - sx; }
            if fv { sy = img.h - 1 - sy; }
            *o = img.px[sy * img.w + sx];
        }
    });
    Img { w, h, px }
}

// ---- geometry ----

/// The affine map from final-frame uv to source uv, and the full size of the final frame.
struct Geo { o: [f32; 2], du: [f32; 2], dv: [f32; 2], w: f32, h: f32 }

impl Geo {
    fn new(p: &Photo, e: &Edit) -> Geo {
        let (sw, sh) = p.levels.first().map_or((1.0, 1.0), |l| (l.w as f32, l.h as f32));
        let turns = e.rot90 % 4;
        let (ow, oh) = if turns % 2 == 1 { (sh, sw) } else { (sw, sh) };
        let angle = if e.angle.is_finite() { e.angle.clamp(-45.0, 45.0).to_radians() } else { 0.0 };
        let (sin, cos) = angle.sin_cos();
        // largest frame of the same shape that fits inside the tilted picture
        let inset = (ow / (ow * cos + oh * sin.abs())).min(oh / (ow * sin.abs() + oh * cos));
        let c = e.crop.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
        let (x0, y0) = (c[0].min(c[2]), c[1].min(c[3]));
        let (cw, ch) = ((c[2] - c[0]).abs().max(0.001), (c[3] - c[1]).abs().max(0.001));
        let map = |u: f32, v: f32| {
            let (dx, dy) = ((x0 + u * cw - 0.5) * inset * ow, (y0 + v * ch - 0.5) * inset * oh);
            let mut x = (dx * cos + dy * sin) / ow + 0.5;
            let mut y = (-dx * sin + dy * cos) / oh + 0.5;
            if e.flip_h { x = 1.0 - x; }
            if e.flip_v { y = 1.0 - y; }
            match turns { 1 => [y, 1.0 - x], 2 => [1.0 - x, 1.0 - y], 3 => [1.0 - y, x], _ => [x, y] }
        };
        let (o, a, b) = (map(0.0, 0.0), map(1.0, 0.0), map(0.0, 1.0));
        Geo { o, du: [a[0] - o[0], a[1] - o[1]], dv: [b[0] - o[0], b[1] - o[1]], w: inset * ow * cw, h: inset * oh * ch }
    }
    fn src(&self, u: f32, v: f32) -> [f32; 2] { [self.o[0] + u * self.du[0] + v * self.dv[0], self.o[1] + u * self.du[1] + v * self.dv[1]] }
    fn frame(&self, s: [f32; 2]) -> [f32; 2] {
        let (x, y) = (s[0] - self.o[0], s[1] - self.o[1]);
        let det = self.du[0] * self.dv[1] - self.dv[0] * self.du[1];
        [(x * self.dv[1] - y * self.dv[0]) / det, (y * self.du[0] - x * self.du[1]) / det]
    }
}

pub fn out_size(p: &Photo, e: &Edit) -> (usize, usize) {
    let g = Geo::new(p, e);
    ((g.w.round() as usize).max(1), (g.h.round() as usize).max(1))
}
pub fn src_uv(p: &Photo, e: &Edit, u: f32, v: f32) -> [f32; 2] { Geo::new(p, e).src(u, v) }
pub fn frame_uv(p: &Photo, e: &Edit, uv: [f32; 2]) -> [f32; 2] { Geo::new(p, e).frame(uv) }

// ---- neighbourhood filters ----

fn luma(c: Rgb) -> f32 { c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2] }
fn smooth(a: f32, b: f32, x: f32) -> f32 { let t = ((x - a) / (b - a).max(1e-6)).clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) }

/// Mean over a (2r+1) square, edges repeated.
fn boxf(src: &[f32], w: usize, r: usize) -> Vec<f32> {
    let h = src.len() / w;
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut across = vec![0.0; src.len()];
    across.par_chunks_mut(w).zip(src.par_chunks(w)).for_each(|(out, row)| {
        let get = |i: isize| row[i.clamp(0, w as isize - 1) as usize];
        let mut sum: f32 = (-(r as isize)..=r as isize).map(get).sum();
        for (x, o) in out.iter_mut().enumerate() {
            *o = sum * norm;
            sum += get((x + r + 1) as isize) - get(x as isize - r as isize);
        }
    });
    let mut out = vec![0.0; src.len()];
    let band = h.div_ceil(rayon::current_num_threads()).max(1);
    out.par_chunks_mut(w * band).enumerate().for_each(|(n, chunk)| {
        let row = |y: isize| &across[y.clamp(0, h as isize - 1) as usize * w..][..w];
        let top = (n * band) as isize;
        let mut sum = vec![0.0f32; w];
        for y in top - r as isize..=top + r as isize { for (s, v) in sum.iter_mut().zip(row(y)) { *s += v; } }
        for (dy, o) in chunk.chunks_mut(w).enumerate() {
            let y = top + dy as isize;
            for (((o, s), add), sub) in o.iter_mut().zip(&mut sum).zip(row(y + r as isize + 1)).zip(row(y - r as isize)) {
                *o = *s * norm;
                *s += add - sub;
            }
        }
    });
    out
}

fn mul(a: &[f32], b: &[f32]) -> Vec<f32> { a.par_iter().zip(b).map(|(x, y)| x * y).collect() }

/// Guided filter coefficients: the smoothed version of `p` is `a * guide + b`.
fn guided(guide: &[f32], p: &[f32], w: usize, r: usize, eps: f32) -> (Vec<f32>, Vec<f32>) {
    let same = std::ptr::eq(guide, p);
    let (mi, mii) = (boxf(guide, w, r), boxf(&mul(guide, guide), w, r));
    let other = (!same).then(|| (boxf(p, w, r), boxf(&mul(guide, p), w, r)));
    let (mp, mip) = other.as_ref().map_or((&mi, &mii), |(a, b)| (a, b));
    let a: Vec<f32> = (0..p.len()).into_par_iter().map(|i| (mip[i] - mi[i] * mp[i]) / ((mii[i] - mi[i] * mi[i]).max(0.0) + eps)).collect();
    let b: Vec<f32> = (0..p.len()).into_par_iter().map(|i| mp[i] - a[i] * mi[i]).collect();
    (boxf(&a, w, r), boxf(&b, w, r))
}

/// An edge-aware blur of the whole source, kept small. Being in source space, it is the same
/// for every view and output size.
struct Around { w: usize, h: usize, ab: Vec<[f32; 2]> }

impl Around {
    fn new(img: &Img, radius: f32, eps: f32) -> Around {
        let g: Vec<f32> = img.px.par_iter().map(|&c| luma(c).max(0.0).sqrt()).collect();
        let r = ((img.w.max(img.h) as f32 * radius) as usize).max(1);
        let (a, b) = guided(&g, &g, img.w, r, eps);
        Around { w: img.w, h: img.h, ab: a.into_iter().zip(b).map(|(a, b)| [a, b]).collect() }
    }
    /// The blurred sqrt-luma at `uv` for a pixel whose own sqrt-luma is `g`.
    fn at(&self, uv: [f32; 2], g: f32) -> f32 {
        let x = (uv[0] * self.w as f32 - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (uv[1] * self.h as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let q = |i: usize| self.ab[i][0] * g + self.ab[i][1];
        let top = q(y0 * self.w + x0) * (1.0 - fx) + q(y0 * self.w + x1) * fx;
        let bot = q(y1 * self.w + x0) * (1.0 - fx) + q(y1 * self.w + x1) * fx;
        (top + (bot - top) * fy).max(0.0)
    }
}

/// Edge-preserving noise reduction, gentle on brightness and strong on colour: one pass that
/// averages only neighbours that look alike. `scale` is output pixels per source pixel.
fn denoise(px: &[Rgb], w: usize, long: f32, scale: f32, amt: f32) -> Vec<Rgb> {
    let k = (amt / 100.0).clamp(0.0, 1.0);
    // brightness, then red and blue as differences from it
    let yc: Vec<Rgb> = px.par_iter().map(|&c| {
        let y = luma(c).max(0.0).sqrt();
        [y, c[0].max(0.0).sqrt() - y, c[2].max(0.0).sqrt() - y]
    }).collect();
    let h = yc.len() / w;
    // when shrunk, averaging has already removed most of the noise
    let strength = scale.clamp(0.25, 1.0).sqrt();
    let near = ((long * scale * 0.0003).round() as isize).max(1);
    let far = ((long * scale * 0.0012).round() as isize).max(near + 1);
    let (inv_y, inv_edge, inv_c) = (1.0 / (0.06 * k * strength + 1e-3).powi(2), 1.0 / (0.12f32).powi(2), 1.0 / (0.25 * k + 1e-3).powi(2));
    let mut out = vec![[0.0; 3]; px.len()];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let me = yc[y * w + x];
            let (mut l, mut ln, mut a, mut b, mut cn) = (me[0], 1.0, me[1], me[2], 1.0);
            for (step, for_luma) in [(near, true), (far, false)] {
                // a plus close in, a cross further out
                let ring = if for_luma { [(0, -1), (-1, 0), (1, 0), (0, 1)] } else { [(-1, -1), (1, -1), (-1, 1), (1, 1)] };
                for (dx, dy) in ring {
                    let sx = (x as isize + dx * step).clamp(0, w as isize - 1) as usize;
                    let sy = (y as isize + dy * step).clamp(0, h as isize - 1) as usize;
                    let v = yc[sy * w + sx];
                    let d = (v[0] - me[0]).powi(2);
                    if for_luma {
                        let t = d * inv_y;
                        let t = 1.0 / (1.0 + t * t);
                        l += v[0] * t; ln += t;
                    }
                    let t = 1.0 / (1.0 + d * inv_edge + ((v[1] - me[1]).powi(2) + (v[2] - me[2]).powi(2)) * inv_c);
                    a += v[1] * t; b += v[2] * t; cn += t;
                }
            }
            let l = (l / ln).max(0.0);
            let mix = k.sqrt();
            let (r, bl) = ((l + me[1] + (a / cn - me[1]) * mix).max(0.0).powi(2), (l + me[2] + (b / cn - me[2]) * mix).max(0.0).powi(2));
            *o = [r, ((l * l - LUMA[0] * r - LUMA[2] * bl) / LUMA[1]).max(0.0), bl];
        }
    });
    out
}

// ---- heals and masks ----

struct Patch { at: [f32; 2], shift: [f32; 2], r: f32, fix: Rgb }

fn patches(p: &Photo, heals: &[Heal]) -> Vec<Patch> {
    let Some(full) = p.levels.first() else { return vec![] };
    let (w, h) = (full.w as f32, full.h as f32);
    let long = w.max(h);
    heals.iter().filter(|x| x.r > 0.0 && x.r.is_finite()).map(|x| {
        let r = x.r * long;
        let level = ((r / 8.0).max(1.0).log2() as usize).min(p.levels.len() - 1);
        let img = &p.levels[level];
        // average of a ring just outside the circle
        let ring = |c: [f32; 2]| {
            let mut sum = [0.0; 3];
            for i in 0..24 {
                let (s, cs) = (i as f32 / 24.0 * std::f32::consts::TAU).sin_cos();
                let v = img.at(c[0] + cs * r * 1.15 / w, c[1] + s * r * 1.15 / h);
                for k in 0..3 { sum[k] += v[k] / 24.0; }
            }
            sum
        };
        let (to, from) = (ring(x.at), ring(x.from));
        Patch { at: x.at, shift: [x.from[0] - x.at[0], x.from[1] - x.at[1]], r, fix: std::array::from_fn(|i| to[i] - from[i]) }
    }).collect()
}

fn mask_weight(m: &Mask, uv: [f32; 2], w: f32, h: f32) -> f32 {
    let f = (m.feather / 100.0).clamp(0.0, 1.0);
    let v = match m.kind {
        MaskKind::Radial => {
            let (x, y) = ((uv[0] - m.a[0]) / m.b[0].abs().max(1e-4), (uv[1] - m.a[1]) / m.b[1].abs().max(1e-4));
            1.0 - smooth(1.0 - f, 1.0, (x * x + y * y).sqrt())
        }
        MaskKind::Linear => {
            let (dx, dy) = ((m.b[0] - m.a[0]) * w, (m.b[1] - m.a[1]) * h);
            let t = ((uv[0] - m.a[0]) * w * dx + (uv[1] - m.a[1]) * h * dy) / (dx * dx + dy * dy).max(1e-4);
            1.0 - smooth(0.5 - 0.5 * f, 0.5 + 0.5 * f, t)
        }
    };
    if m.invert { 1.0 - v } else { v }
}

// ---- tone ----

const CUBE: usize = 40;
/// Largest linear value the tables cover, the same headroom `Prep` has.
const TOP: f32 = 4.0;

/// `Prep::px`, tabulated when colour work makes it slow and there are enough pixels to repay it.
struct Tone { prep: Prep, cube: Vec<Rgb>, gain: Vec<f32> }

impl Tone {
    fn new(a: &Adj, pixels: usize) -> Tone {
        let colour = a.bw || a.saturation != 0.0 || a.vibrance != 0.0 || a.shadow_amt != 0.0 || a.high_amt != 0.0 || a.bands.iter().flatten().any(|v| *v != 0.0);
        if !colour || pixels < 200_000 { return Tone { prep: Prep::new(a), cube: vec![], gain: vec![] }; }
        // highlights and shadows depend on the neighbourhood, so they stay outside the cube as a plain gain
        let prep = Prep::new(&Adj { highlights: 0.0, shadows: 0.0, ..a.clone() });
        let level = |i: usize| (i as f32 / (CUBE - 1) as f32).powi(4) * TOP;
        let cube = (0..CUBE * CUBE * CUBE).into_par_iter().map(|i| prep.px([level(i / CUBE / CUBE), level(i / CUBE % CUBE), level(i % CUBE)], 0.0)).collect();
        // the same curve `Prep::px` applies, over sqrt(around)
        let gain = if a.highlights == 0.0 && a.shadows == 0.0 { vec![] } else {
            (0..1024).map(|i| {
                let around = (i as f32 / 1023.0).powi(2) * TOP;
                let y = grade::to_srgb(around * 2f32.powf(a.exposure)).min(1.3);
                2f32.powf(a.shadows / 100.0 * 1.7 * (1.0 - smooth(0.05, 0.6, y)) + a.highlights / 100.0 * 1.6 * smooth(0.45, 1.0, y))
            }).collect()
        };
        Tone { prep, cube, gain }
    }

    fn px(&self, mut c: Rgb, around: f32) -> Rgb {
        if self.cube.is_empty() { return self.prep.px(c, around); }
        if !self.gain.is_empty() {
            let g = self.gain[((around.max(0.0) / TOP).sqrt().min(1.0) * 1023.0 + 0.5) as usize];
            c = c.map(|v| v * g);
        }
        let t = c.map(|v| (v.clamp(0.0, TOP) / TOP).sqrt().sqrt() * (CUBE - 1) as f32);
        let i = t.map(|v| (v as usize).min(CUBE - 2));
        let f: Rgb = std::array::from_fn(|k| t[k] - i[k] as f32);
        // tetrahedral interpolation: walk the cell's edges from the largest fraction to the smallest
        let mut order = [(f[0], CUBE * CUBE), (f[1], CUBE), (f[2], 1)];
        if order[0].0 < order[1].0 { order.swap(0, 1); }
        if order[1].0 < order[2].0 { order.swap(1, 2); }
        if order[0].0 < order[1].0 { order.swap(0, 1); }
        let mut at = i[0] * CUBE * CUBE + i[1] * CUBE + i[2];
        let mut prev = self.cube[at];
        let mut out = prev;
        for (w, step) in order {
            at += step;
            let next = self.cube[at];
            for k in 0..3 { out[k] += (next[k] - prev[k]) * w; }
            prev = next;
        }
        out
    }
}

// ---- rendering ----

fn settings(e: &Edit) -> Adj {
    match grade::look(&e.look) { Some(l) => e.adj.with_look(l, (e.look_amt / 100.0).clamp(0.0, 1.0)), None => e.adj.clone() }
}

/// The finished picture: the developed photo with its layers on top.
pub fn render(p: &Photo, e: &Edit, view: [f32; 4], w: usize, h: usize) -> Vec<[u8; 3]> {
    let mut o = develop(p, e, view, w, h);
    crate::layers::draw(&mut o, p, e, view, w, h);
    o
}
/// The photo without its layers.
pub fn develop(p: &Photo, e: &Edit, view: [f32; 4], w: usize, h: usize) -> Vec<[u8; 3]> {
    let mut out = vec![[0u8; 3]; w * h];
    let Some(full) = p.levels.first() else { return out };
    if out.is_empty() { return out; }
    let g = Geo::new(p, e);
    let (fw, fh) = (full.w as f32, full.h as f32);
    let long = fw.max(fh);
    let (vw, vh) = ((view[2] - view[0]).max(1e-6), (view[3] - view[1]).max(1e-6));
    let (stepx, stepy) = (vw * g.w / w as f32, vh * g.h / h as f32); // source pixels per output pixel
    let step = stepx.max(stepy);
    let scale = 1.0 / step;

    let adj = settings(e);
    let tone = Tone::new(&adj, w * h);
    let masks: Vec<(&Mask, Tone)> = e.masks.iter().map(|m| (m, Tone::new(&adj.with_look(&m.adj, 1.0), w * h))).collect();
    let used = |f: fn(&Adj) -> f32| f(&adj) != 0.0 || masks.iter().any(|m| f(&m.0.adj) != 0.0);

    // the level closest in size; several samples only when even the smallest is much too big
    let level = ((step * 4.0 / 3.0).max(1.0).log2() as usize).min(p.levels.len() - 1);
    let img = &p.levels[level];
    let taps = (step * img.w as f32 / fw / 1.5).ceil().clamp(1.0, 4.0) as usize;
    let patches = patches(p, &e.heals);
    let uv_at = |x: f32, y: f32| g.src(view[0] + x / w as f32 * vw, view[1] + y / h as f32 * vh);
    let sample = |uv: [f32; 2]| {
        let mut c = img.at(uv[0], uv[1]);
        for q in &patches {
            let (dx, dy) = ((uv[0] - q.at[0]) * fw, (uv[1] - q.at[1]) * fh);
            if dx * dx + dy * dy >= q.r * q.r { continue; }
            let d = dx.hypot(dy) / q.r;
            let s = img.at(uv[0] + q.shift[0], uv[1] + q.shift[1]);
            let k = 1.0 - smooth(0.65, 1.0, d);
            for i in 0..3 { c[i] += ((s[i] + q.fix[i]).max(0.0) - c[i]) * k; }
        }
        c
    };
    let mut base = vec![[0.0f32; 3]; w * h];
    base.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let n = 1.0 / (taps * taps) as f32;
        for (x, o) in row.iter_mut().enumerate() {
            if taps == 1 { *o = sample(uv_at(x as f32 + 0.5, y as f32 + 0.5)); continue; }
            for j in 0..taps {
                for i in 0..taps {
                    let c = sample(uv_at(x as f32 + (i as f32 + 0.5) / taps as f32, y as f32 + (j as f32 + 0.5) / taps as f32));
                    for k in 0..3 { o[k] += c[k] * n; }
                }
            }
        }
    });

    let dn_max = masks.iter().fold(adj.denoise, |m, k| m.max(adj.denoise + k.0.adj.denoise));
    let clean = (dn_max > 0.0).then(|| denoise(&base, w, long, scale, dn_max));
    // brightness of the picture before the local tools, for the unsharp mask
    let bright: Option<Vec<f32>> = used(|a| a.sharpen).then(|| clean.as_ref().unwrap_or(&base).par_iter().map(|&c| luma(c).max(0.0).sqrt()).collect());
    let small = &p.levels[p.levels.len() - 1];
    let wide = used(|a| a.highlights) || used(|a| a.shadows);
    let wide = wide.then(|| Around::new(small, 0.03, 0.01));
    let mid = used(|a| a.clarity).then(|| Around::new(small, 0.012, 0.02));
    // grain has a fixed size on the picture; shrunk below a pixel it averages out
    let cell = (long / 2400.0).max(1.0);
    let grain_seen = (cell * scale).min(1.0);

    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let mut weight = vec![0.0f32; masks.len()];
        for (x, o) in row.iter_mut().enumerate() {
            let i = y * w + x;
            let (u, v) = (view[0] + (x as f32 + 0.5) / w as f32 * vw, view[1] + (y as f32 + 0.5) / h as f32 * vh);
            let uv = g.src(u, v);
            let (mut dn, mut sh, mut cl, mut vig, mut gr) = (adj.denoise, adj.sharpen, adj.clarity, adj.vignette, adj.grain);
            for (k, (m, _)) in masks.iter().enumerate() {
                let t = mask_weight(m, uv, fw, fh);
                weight[k] = t;
                dn += m.adj.denoise * t; sh += m.adj.sharpen * t; cl += m.adj.clarity * t; vig += m.adj.vignette * t; gr += m.adj.grain * t;
            }
            let mut c = base[i];
            if let Some(clean) = &clean {
                let t = (dn / dn_max).clamp(0.0, 1.0);
                for k in 0..3 { c[k] += (clean[i][k] - c[k]) * t; }
            }
            let gy = luma(c).max(0.0).sqrt();
            let mut new = gy;
            if let Some(m) = &mid {
                let k = cl.clamp(-100.0, 100.0) / 100.0;
                let mids = 1.0 - ((gy.min(1.0) - 0.5) * 1.6).powi(2);
                new += (gy - m.at(uv, gy)) * k * if k > 0.0 { 1.2 * mids.max(0.3) } else { 0.7 };
            }
            if let Some(s) = &bright {
                let row = |y: usize| s[y * w + x.saturating_sub(1)] + 2.0 * s[y * w + x] + s[y * w + (x + 1).min(w - 1)];
                let d = s[i] - (row(y.saturating_sub(1)) + 2.0 * row(y) + row((y + 1).min(h - 1))) / 16.0;
                // small differences are mostly noise
                new += d * (sh.clamp(0.0, 150.0) / 100.0 * 1.8 * scale.clamp(0.4, 1.0)) * (d.abs() / (d.abs() + 0.008));
            }
            if new != gy && gy > 1e-4 {
                let k = (new.max(0.0) / gy).min(3.0).powi(2);
                c = c.map(|v| v * k);
            }
            let around = wide.as_ref().map_or_else(|| luma(c), |a| a.at(uv, gy).powi(2));
            let first = tone.px(c, around);
            let mut d = first;
            for (k, (_, mp)) in masks.iter().enumerate() {
                if weight[k] <= 0.0 { continue; }
                let other = mp.px(c, around);
                for j in 0..3 { d[j] += (other[j] - first[j]) * weight[k]; }
            }
            if vig != 0.0 { d = grade::vignette(d, u, v, vig.clamp(-100.0, 100.0)); }
            if gr > 0.0 {
                let n = grade::noise((u * g.w / cell).floor() as i32, (v * g.h / cell).floor() as i32, 7);
                d = grade::grain(d, n * grain_seen, gr.min(100.0));
            }
            *o = d.map(|v| (v * 255.0 + 0.5) as u8);
        }
    });
    out
}

// ---- analysis ----

pub fn histogram(px: &[[u8; 3]]) -> [[u32; 256]; 3] {
    let mut h = [[0u32; 256]; 3];
    for p in px { for c in 0..3 { h[c][p[c] as usize] += 1; } }
    h
}

pub fn auto(p: &Photo, e: &Edit) -> Adj {
    let plain = Edit { adj: Adj::default(), look: "none".into(), masks: vec![], ..e.clone() };
    let (ow, oh) = out_size(p, &plain);
    let k = 384.0 / ow.max(oh) as f32;
    let px = develop(p, &plain, [0.0, 0.0, 1.0, 1.0], ((ow as f32 * k) as usize).max(1), ((oh as f32 * k) as usize).max(1));
    let mut a = e.adj.clone();
    let mut y: Vec<f32> = px.iter().map(|c| luma(c.map(|v| LIN8[v as usize]))).collect();
    if y.is_empty() { return a; }
    y.sort_by(f32::total_cmp);
    let pct = |q: f32| y[((y.len() - 1) as f32 * q) as usize];
    let (low, shade, median, high) = (pct(0.005), pct(0.15), pct(0.5), pct(0.99));

    let mut ev = ((0.18 / median.max(0.005)).log2() * 0.55).clamp(-1.2, 1.5);
    if ev > 0.0 { ev = ev.min((1.15 / high.max(0.01)).log2().max(0.0)); }
    a.exposure = (ev * 100.0).round() / 100.0;
    let shown = |v: f32| grade::to_srgb(v * 2f32.powf(a.exposure)).min(1.0);
    a.blacks = -((shown(low) - 0.02) * 250.0).clamp(0.0, 35.0).round();
    a.whites = ((0.94 - shown(high)) * 150.0).clamp(0.0, 30.0).round();
    a.highlights = -((shown(high) - 0.94) * 500.0).clamp(0.0, 30.0).round();
    a.shadows = ((0.22 - shown(shade)) * 150.0).clamp(0.0, 30.0).round();
    a.contrast = ((0.75 - (shown(high) - shown(low))) * 60.0).clamp(0.0, 18.0).round();

    // grey world over the mid-tones, only part of the way so sunsets stay warm
    let (mut sum, mut n, mut chroma) = ([0.0f32; 3], 0, 0.0f32);
    for c in &px {
        let (max, min) = (*c.iter().max().unwrap_or(&0), *c.iter().min().unwrap_or(&0));
        chroma += (max - min) as f32 / 255.0;
        if max < 250 && min > 12 { for i in 0..3 { sum[i] += LIN8[c[i] as usize]; } n += 1; }
    }
    if n > px.len() / 20 {
        let [r, g, b] = sum.map(|v| v / n as f32);
        a.temp = ((b - r) / (0.38 * (r + b)).max(1e-4) * 40.0).clamp(-22.0, 22.0).round();
        a.tint = ((g - (r + b) / 2.0) / (g + (r + b) / 2.0).max(1e-4) * 250.0).clamp(-12.0, 12.0).round();
    }
    let colour = chroma / px.len() as f32;
    a.vibrance = if colour < 0.02 { 0.0 } else { ((0.25 - colour) * 80.0).clamp(0.0, 15.0).round() };
    a
}

// ---- saving ----

pub fn save(p: &Photo, e: &Edit, path: &Path, quality: u8, max_edge: Option<usize>) -> Result<(), String> {
    let kind = ext(path);
    if !matches!(kind.as_str(), "jpg" | "jpeg" | "png" | "webp" | "tif" | "tiff") { return Err("Save as .jpg, .png, .webp or .tif.".into()); }
    let (mut w, mut h) = out_size(p, e);
    if let Some(m) = max_edge.filter(|&m| m > 0 && m < w.max(h)) {
        let k = m as f64 / w.max(h) as f64;
        (w, h) = (((w as f64 * k).round() as usize).max(1), ((h as f64 * k).round() as usize).max(1));
    }
    let px = render(p, e, [0.0, 0.0, 1.0, 1.0], w, h);
    let name = path.file_name().and_then(|n| n.to_str()).ok_or("That is not a usable file name.")?;
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", crate::model::uid()));
    let done = write(&tmp, &kind, px.as_flattened(), w as u32, h as u32, quality).and_then(|_| std::fs::rename(&tmp, path).map_err(|e| e.to_string()));
    done.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("The picture could not be saved: {e}")
    })
}

fn write(tmp: &Path, kind: &str, data: &[u8], w: u32, h: u32, quality: u8) -> Result<(), String> {
    use image::ExtendedColorType::Rgb8;
    let mut out = BufWriter::new(File::create(tmp).map_err(|e| e.to_string())?);
    match kind {
        "png" => image::codecs::png::PngEncoder::new(&mut out).write_image(data, w, h, Rgb8),
        // this encoder is lossless, so quality does not apply
        "webp" => image::codecs::webp::WebPEncoder::new_lossless(&mut out).write_image(data, w, h, Rgb8),
        "tif" | "tiff" => image::codecs::tiff::TiffEncoder::new(&mut out).write_image(data, w, h, Rgb8),
        _ => image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100)).write_image(data, w, h, Rgb8),
    }.map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    const ALL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

    fn photo(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 3]) -> Photo {
        let px = (0..w * h).map(|i| f(i % w, i / w).map(|v| LIN8[v as usize])).collect();
        let mut levels = vec![Img { w, h, px }];
        while let Some(l) = levels.last().filter(|l| l.w.max(l.h) > 1024) { let n = l.half(); levels.push(n); }
        Photo { path: "x".into(), levels, camera: String::new() }
    }
    fn scene(w: usize, h: usize) -> Photo {
        photo(w, h, |x, y| {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let n = (grade::noise(x as i32, y as i32, 3) * 12.0) as i32;
            let edge = if u > 0.6 { 70 } else { 0 };
            [(40.0 + 160.0 * u) as i32, (60.0 + 120.0 * v) as i32, 90 + edge].map(|c| (c + n).clamp(0, 255) as u8)
        })
    }
    fn everything() -> Edit {
        let mut adj = Adj { exposure: 0.3, contrast: 20.0, highlights: -30.0, shadows: 35.0, whites: 10.0, blacks: -10.0, temp: 12.0, tint: -5.0, saturation: 10.0, vibrance: 20.0, fade: 8.0, shadow_amt: 15.0, high_amt: 12.0, clarity: 30.0, sharpen: 40.0, denoise: 30.0, vignette: -25.0, grain: 20.0, curve: vec![[0.0, 0.0], [0.5, 0.55], [1.0, 1.0]], ..Default::default() };
        adj.bands[5] = [10.0, 20.0, -10.0];
        Edit {
            adj, look: "gobi".into(), angle: 2.5, crop: [0.02, 0.03, 0.97, 0.96],
            masks: vec![Mask { kind: MaskKind::Radial, a: [0.4, 0.5], b: [0.2, 0.3], feather: 60.0, invert: false, adj: Adj { exposure: 0.6, sharpen: 20.0, ..Default::default() } }],
            heals: vec![Heal { at: [0.3, 0.3], from: [0.4, 0.3], r: 0.02 }],
            ..Default::default()
        }
    }
    fn mean_diff(a: &[[u8; 3]], b: &[[u8; 3]]) -> f32 {
        a.as_flattened().iter().zip(b.as_flattened()).map(|(a, b)| (*a as f32 - *b as f32).abs()).sum::<f32>() / (a.len() * 3) as f32
    }
    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("coffee-photo-{}", crate::model::uid()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn neutral_edit_round_trips_and_saves_reload() {
        let d = dir();
        let src: Vec<u8> = (0..64 * 48 * 3).map(|i| (i * 7 % 256) as u8).collect();
        image::save_buffer(d.join("a.png"), &src, 64, 48, image::ExtendedColorType::Rgb8).unwrap();
        let p = load(&d.join("a.png")).unwrap();
        for name in ["b.png", "b.jpg", "b.webp", "b.tif"] {
            save(&p, &Edit::default(), &d.join(name), 95, None).unwrap();
            let back = load(&d.join(name)).unwrap();
            assert_eq!((back.levels[0].w, back.levels[0].h), (64, 48), "{name}");
        }
        let out = image::open(d.join("b.png")).unwrap().into_rgb8();
        assert!(out.as_raw().iter().zip(&src).all(|(a, b)| a.abs_diff(*b) <= 1));
        save(&p, &Edit::default(), &d.join("c.jpg"), 80, Some(32)).unwrap();
        assert_eq!(image::open(d.join("c.jpg")).unwrap().width(), 32);
        assert!(save(&p, &Edit::default(), &d.join("c.xyz"), 80, None).is_err());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 6, "temp files left behind");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn corrupt_files_are_errors() {
        let d = dir();
        for name in ["bad.jpg", "bad.png", "bad.dng", "bad.cr3", "bad.nef", "empty.arw"] {
            let data: Vec<u8> = if name == "empty.arw" { vec![] } else { b"II*\0\x08\0\0\0garbage".repeat(40) };
            std::fs::write(d.join(name), data).unwrap();
            assert!(load(&d.join(name)).is_err(), "{name}");
        }
        assert!(load(&d.join("missing.jpg")).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn geometry_sizes_and_inverses() {
        let p = scene(400, 200);
        let mut e = Edit::default();
        assert_eq!(out_size(&p, &e), (400, 200));
        e.rot90 = 1;
        assert_eq!(out_size(&p, &e), (200, 400));
        // a clockwise turn brings the source's bottom left to the top left
        let c = src_uv(&p, &e, 0.0, 0.0);
        assert!(c[0].abs() < 1e-5 && (c[1] - 1.0).abs() < 1e-5);
        e.crop = [0.25, 0.0, 0.75, 0.5];
        assert_eq!(out_size(&p, &e), (100, 200));
        for turns in 0..4 {
            for angle in [-45.0, -7.0, 0.0, 12.5] {
                let e = Edit { rot90: turns, angle, flip_h: turns > 1, flip_v: angle > 0.0, ..Default::default() };
                for (u, v) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.3, 0.8)] {
                    let s = src_uv(&p, &e, u, v);
                    assert!(s.iter().all(|x| (-1e-4..=1.0001).contains(x)), "empty corner {s:?}");
                    let f = frame_uv(&p, &e, s);
                    assert!((f[0] - u).abs() < 1e-4 && (f[1] - v).abs() < 1e-4);
                }
                let (w, h) = out_size(&p, &e);
                if angle != 0.0 { assert!(w < if turns % 2 == 1 { 200 } else { 400 } && h < 400); }
            }
        }
    }

    #[test]
    fn preview_matches_export() {
        let p = scene(1600, 1200);
        let e = everything();
        let (w, h) = out_size(&p, &e);
        let full = render(&p, &e, ALL, w, h);
        let (sw, sh) = (w / 4, h / 4);
        let small = render(&p, &e, ALL, sw, sh);
        let shrunk: Vec<[u8; 3]> = (0..sw * sh).map(|i| {
            let (x0, y0) = (i % sw * w / sw, i / sw * h / sh);
            std::array::from_fn(|c| ((0..16).map(|k| full[(y0 + k / 4) * w + x0 + k % 4][c] as u32).sum::<u32>() / 16) as u8)
        }).collect();
        let d = mean_diff(&small, &shrunk);
        assert!(d < 4.0, "mean difference {d}");
        // a zoomed view shows the same thing as that part of the whole
        let part = render(&p, &e, [0.25, 0.25, 0.75, 0.75], w / 2, h / 2);
        let cut: Vec<[u8; 3]> = (0..w / 2 * (h / 2)).map(|i| full[(i / (w / 2) + h / 4) * w + i % (w / 2) + w / 4]).collect();
        let d = mean_diff(&part, &cut);
        assert!(d < 6.0, "zoom difference {d}");
    }

    #[test]
    fn heal_removes_a_dot() {
        let grad = |x: usize| (60 + x / 2) as u8;
        let p = photo(200, 200, |x, y| if (x as i32 - 100).pow(2) + (y as i32 - 100).pow(2) < 36 { [0; 3] } else { [grad(x); 3] });
        let e = Edit { heals: vec![Heal { at: [0.5, 0.5], from: [0.75, 0.5], r: 0.06 }], ..Default::default() };
        let out = render(&p, &e, ALL, 200, 200);
        for y in 90..110 {
            for x in 90..110 { assert!(out[y * 200 + x][0].abs_diff(grad(x)) <= 3, "{x},{y}: {}", out[y * 200 + x][0]); }
        }
    }

    #[test]
    fn masks_auto_and_detail() {
        let p = photo(100, 100, |x, _| [20 + (x / 10) as u8; 3]);
        let m = Mask { kind: MaskKind::Linear, a: [0.0, 0.5], b: [1.0, 0.5], feather: 100.0, invert: false, adj: Adj { exposure: 2.0, ..Default::default() } };
        let out = render(&p, &Edit { masks: vec![m], ..Default::default() }, ALL, 100, 100);
        assert!(out[0][0] > 40 && out[99][0] < 32, "{} {}", out[0][0], out[99][0]);
        let a = auto(&p, &Edit::default());
        assert!(a.exposure > 0.5 && a.temp.abs() < 2.0 && a.tint.abs() < 2.0, "{a:?}");
        assert_eq!(histogram(&[[1, 2, 3]])[2][3], 1);
        // local tools leave a flat picture alone
        let flat = photo(64, 64, |_, _| [128; 3]);
        let e = Edit { adj: Adj { clarity: 100.0, sharpen: 100.0, denoise: 100.0, ..Default::default() }, ..Default::default() };
        assert!(render(&flat, &e, ALL, 64, 64).iter().all(|p| p.iter().all(|v| v.abs_diff(128) <= 1)));
    }

    #[test]
    fn tone_tables_match_prep() {
        let a = settings(&everything());
        let (exact, fast) = (Prep::new(&a), Tone::new(&a, 1_000_000));
        let mut worst = 0.0f32;
        let mut all = vec![];
        for i in 0..4000 {
            let c: Rgb = std::array::from_fn(|k| (grade::noise(i, k as i32, 1) + 0.5).powi(2) * 1.2);
            let (x, y) = (exact.px(c, luma(c)), fast.px(c, luma(c)));
            for k in 0..3 {
                all.push((x[k] - y[k]).abs() * 255.0);
                worst = worst.max((x[k] - y[k]).abs() * 255.0);
            }
        }
        all.sort_by(f32::total_cmp);
        let p99 = all[all.len() * 99 / 100];
        // the largest gaps are where a saturated colour hits the gamut edge near black
        assert!(worst < 9.0 && p99 < 2.5, "{worst} {p99}");
    }

    #[test]
    fn baseline_lifts_dark_raws_only() {
        let mut dark = Img { w: 4, h: 1, px: vec![[0.03; 3], [0.04; 3], [0.05; 3], [0.9; 3]] };
        baseline(&mut dark);
        assert!(dark.px[1][0] > 0.08 && dark.px[3][0] <= 1.15 && dark.px[3][0] > dark.px[2][0]);
        let mut ok = Img { w: 1, h: 1, px: vec![[0.2; 3]] };
        baseline(&mut ok);
        assert_eq!(ok.px[0], [0.2; 3]);
    }

    #[test]
    #[ignore]
    fn bench() {
        let p = scene(6000, 4000);
        let all = everything();
        for (name, e) in [("neutral", Edit::default()), ("every slider", all)] {
            render(&p, &e, ALL, 1600, 1067);
            let t = std::time::Instant::now();
            for _ in 0..10 { std::hint::black_box(render(&p, &e, ALL, 1600, 1067)); }
            println!("{name}: {:.1} ms per 1600px render", t.elapsed().as_secs_f64() * 100.0);
        }
    }
}
