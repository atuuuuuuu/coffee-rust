//! One colour engine for photos and video. Input is linear light with sRGB primaries, output is
//! display sRGB in 0..=1. Everything here works on a single pixel; anything that needs its
//! neighbours lives in `photo.rs`.
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

pub const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];
pub const BANDS: [&str; 8] = ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"];
/// OKLab hue in degrees for the middle of each band.
const BAND_HUE: [f32; 8] = [27.0, 55.0, 105.0, 145.0, 195.0, 255.0, 300.0, 345.0];

/// Sliders. Everything is -100..100 or 0..100 except `exposure`, which is in stops.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Adj {
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub temp: f32,
    pub tint: f32,
    pub saturation: f32,
    pub vibrance: f32,
    pub fade: f32,
    /// Split toning: hue 0..360 and strength 0..100.
    pub shadow_hue: f32,
    pub shadow_amt: f32,
    pub high_hue: f32,
    pub high_amt: f32,
    /// Hue, saturation and lightness for each entry of `BANDS`.
    pub bands: [[f32; 3]; 8],
    /// Tone curve points, x and y in 0..=1, sorted by x. Empty means no curve.
    pub curve: Vec<[f32; 2]>,
    pub bw: bool,
    pub clarity: f32,
    pub sharpen: f32,
    pub denoise: f32,
    pub vignette: f32,
    pub grain: f32,
}

impl Default for Adj {
    fn default() -> Self {
        Adj {
            exposure: 0.0, contrast: 0.0, highlights: 0.0, shadows: 0.0, whites: 0.0, blacks: 0.0, temp: 0.0, tint: 0.0,
            saturation: 0.0, vibrance: 0.0, fade: 0.0, shadow_hue: 220.0, shadow_amt: 0.0, high_hue: 50.0, high_amt: 0.0,
            bands: [[0.0; 3]; 8], curve: vec![], bw: false, clarity: 0.0, sharpen: 0.0, denoise: 0.0, vignette: 0.0, grain: 0.0,
        }
    }
}

impl Adj {
    /// Lay a look over these settings. `k` is its strength, 0..=1.
    pub fn with_look(&self, look: &Adj, k: f32) -> Adj {
        let mut a = self.clone();
        macro_rules! add { ($($f:ident),*) => { $( a.$f += look.$f * k; )* } }
        add!(exposure, contrast, highlights, shadows, whites, blacks, temp, tint, saturation, vibrance, fade, clarity, vignette, grain);
        if a.shadow_amt == 0.0 { a.shadow_hue = look.shadow_hue; a.shadow_amt = look.shadow_amt * k; }
        if a.high_amt == 0.0 { a.high_hue = look.high_hue; a.high_amt = look.high_amt * k; }
        for i in 0..8 { for j in 0..3 { a.bands[i][j] += look.bands[i][j] * k; } }
        if look.bw { a.saturation -= 100.0 * k; }
        a
    }
}

pub fn to_lin(c: f32) -> f32 { if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) } }
pub fn to_srgb(c: f32) -> f32 { if c <= 0.0031308 { c.max(0.0) * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 } }
/// sRGB byte to linear light.
pub static LIN8: LazyLock<[f32; 256]> = LazyLock::new(|| std::array::from_fn(|i| to_lin(i as f32 / 255.0)));

fn smooth(a: f32, b: f32, x: f32) -> f32 { let t = ((x - a) / (b - a)).clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) }

pub fn oklab(c: [f32; 3]) -> [f32; 3] {
    let l = (0.41222146 * c[0] + 0.53633255 * c[1] + 0.051445995 * c[2]).max(0.0).cbrt();
    let m = (0.2119035 * c[0] + 0.6806995 * c[1] + 0.10739696 * c[2]).max(0.0).cbrt();
    let s = (0.08830246 * c[0] + 0.28171885 * c[1] + 0.6299787 * c[2]).max(0.0).cbrt();
    [0.21045426 * l + 0.7936178 * m - 0.004072047 * s, 1.9779985 * l - 2.4285922 * m + 0.4505937 * s, 0.025904037 * l + 0.78277177 * m - 0.80867577 * s]
}
pub fn unoklab(c: [f32; 3]) -> [f32; 3] {
    let l = (c[0] + 0.39633778 * c[1] + 0.21580376 * c[2]).powi(3);
    let m = (c[0] - 0.105561346 * c[1] - 0.06385417 * c[2]).powi(3);
    let s = (c[0] - 0.08948418 * c[1] - 1.2914855 * c[2]).powi(3);
    [4.0767417 * l - 3.3077116 * m + 0.23096994 * s, -1.268438 * l + 2.6097574 * m - 0.34131938 * s, -0.0041960863 * l - 0.7034186 * m + 1.7076147 * s]
}

const LUT_N: usize = 2048;
/// Linear light above this is treated as this. Leaves two stops of headroom for RAW highlights.
const LUT_MAX: f32 = 4.0;

/// `Adj` with the slow parts worked out ahead of time. Build once per frame, then call `px`.
pub struct Prep {
    adj: Adj,
    gain: [f32; 3],
    lut: Vec<f32>,
    colour: bool,
    local: bool,
}

/// Fritsch-Carlson monotone cubic through the curve points.
pub fn curve_at(p: &[[f32; 2]], x: f32) -> f32 {
    if p.len() < 2 { return x; }
    if x <= p[0][0] { return p[0][1]; }
    if x >= p[p.len() - 1][0] { return p[p.len() - 1][1]; }
    let i = p.windows(2).position(|w| x < w[1][0]).unwrap_or(p.len() - 2);
    let d = |j: usize| (p[j + 1][1] - p[j][1]) / (p[j + 1][0] - p[j][0]).max(1e-4);
    let m = |j: usize| {
        if j == 0 { return d(0); }
        if j == p.len() - 1 { return d(j - 1); }
        let (a, b) = (d(j - 1), d(j));
        if a * b <= 0.0 { 0.0 } else { 2.0 * a * b / (a + b) }
    };
    let h = (p[i + 1][0] - p[i][0]).max(1e-4);
    let t = (x - p[i][0]) / h;
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * p[i][1] + (t3 - 2.0 * t2 + t) * h * m(i) + (3.0 * t2 - 2.0 * t3) * p[i + 1][1] + (t3 - t2) * h * m(i + 1)
}

impl Prep {
    pub fn new(a: &Adj) -> Prep {
        let e = 2f32.powf(a.exposure);
        let (t, g) = (a.temp / 100.0, a.tint / 100.0);
        let mut gain = [1.0 + 0.38 * t + 0.1 * g, 1.0 - 0.2 * g, 1.0 - 0.38 * t + 0.1 * g];
        let y: f32 = (0..3).map(|i| gain[i] * LUMA[i]).sum(); // warmer must not also mean brighter
        for v in &mut gain { *v *= e / y; }
        let (con, wh, bl) = (a.contrast / 100.0, a.whites / 100.0, a.blacks / 100.0);
        let lut = (0..LUT_N).map(|i| {
            let r = i as f32 / (LUT_N - 1) as f32;
            let mut v = to_srgb(r * r * LUT_MAX);
            // pushing exposure up rolls highlights off instead of clipping them
            let knee = if v > 0.8 { 0.8 + 0.2 * (1.0 - (-(v - 0.8) / 0.2).exp()) } else { v };
            let k = a.exposure.clamp(0.0, 1.0);
            v = v.min(1.0) * (1.0 - k) + knee * k;
            v += wh * 0.22 * v * v * v;
            v += bl * 0.18 * (1.0 - v.min(1.0)).powi(4) * if bl < 0.0 { smooth(0.0, 0.05, v).max(0.4) } else { 1.0 };
            v = v.clamp(0.0, 1.0);
            // contrast pivots on middle grey, so it does not change overall brightness
            let k = if con >= 0.0 { 1.0 + 1.3 * con } else { 1.0 + 0.75 * con };
            let p = 0.46;
            v = if con >= 0.0 { if v < p { p * (v / p).powf(k) } else { 1.0 - (1.0 - p) * ((1.0 - v) / (1.0 - p)).powf(k) } } else { p + (v - p) * k };
            curve_at(&a.curve, v.clamp(0.0, 1.0)).clamp(0.0, 1.0)
        }).collect();
        Prep {
            colour: a.bw || a.saturation != 0.0 || a.vibrance != 0.0 || a.shadow_amt != 0.0 || a.high_amt != 0.0 || a.bands.iter().flatten().any(|v| *v != 0.0),
            local: a.highlights != 0.0 || a.shadows != 0.0,
            adj: a.clone(), gain, lut,
        }
    }

    fn tone(&self, v: f32) -> f32 {
        let x = (v.clamp(0.0, LUT_MAX) / LUT_MAX).sqrt() * (LUT_N - 1) as f32;
        let i = (x as usize).min(LUT_N - 2);
        let f = x - i as f32;
        self.lut[i] * (1.0 - f) + self.lut[i + 1] * f
    }

    /// `around` is the linear brightness of the area near this pixel, before exposure. Pass the
    /// pixel's own luma when there is no blurred copy; a blurred one keeps local contrast intact.
    pub fn px(&self, mut c: [f32; 3], around: f32) -> [f32; 3] {
        for i in 0..3 { c[i] = (c[i] * self.gain[i]).max(0.0); }
        let a = &self.adj;
        if self.local {
            let y = to_srgb((around * 2f32.powf(a.exposure)).max(0.0)).min(1.3);
            let g = 2f32.powf(a.shadows / 100.0 * 1.7 * (1.0 - smooth(0.05, 0.6, y)) + a.highlights / 100.0 * 1.6 * smooth(0.45, 1.0, y));
            for v in &mut c { *v *= g; }
        }
        if self.colour { c = self.recolour(c); }
        let f = a.fade / 100.0;
        c.map(|v| self.tone(v) * (1.0 - 0.2 * f) + 0.14 * f)
    }

    fn recolour(&self, c: [f32; 3]) -> [f32; 3] {
        let a = &self.adj;
        let [mut l, mut x, mut y] = oklab(c);
        let ch = (x * x + y * y).sqrt();
        if a.bands.iter().flatten().any(|v| *v != 0.0) && ch > 1e-4 {
            let h = y.atan2(x).to_degrees().rem_euclid(360.0);
            let i = (0..8).rev().find(|&i| h >= BAND_HUE[i]).unwrap_or(7);
            let j = (i + 1) % 8;
            let span = (BAND_HUE[j] - BAND_HUE[i]).rem_euclid(360.0);
            let t = smooth(0.0, 1.0, (h - BAND_HUE[i]).rem_euclid(360.0) / span);
            let m = |k: usize| a.bands[i][k] * (1.0 - t) + a.bands[j][k] * t;
            let w = smooth(0.01, 0.06, ch); // leave near-greys alone
            let (s, cs) = (m(0) / 100.0 * 30.0 * w).to_radians().sin_cos();
            let k = (1.0 + m(1) / 100.0 * w).max(0.0);
            (x, y) = ((x * cs - y * s) * k, (x * s + y * cs) * k);
            l *= 1.0 + m(2) / 100.0 * 0.35 * w;
        }
        let v = a.vibrance / 100.0 * if a.vibrance > 0.0 { 1.0 - smooth(0.02, 0.2, ch) } else { 1.0 };
        let k = if a.bw { 0.0 } else { ((1.0 + a.saturation / 100.0) * (1.0 + v * 0.8)).max(0.0) };
        x *= k; y *= k;
        let mut split = |h: f32, amt: f32, w: f32| {
            let (s, cs) = h.to_radians().sin_cos();
            x += cs * amt / 100.0 * 0.09 * w; y += s * amt / 100.0 * 0.09 * w;
        };
        if a.shadow_amt != 0.0 { split(a.shadow_hue, a.shadow_amt, 1.0 - smooth(0.1, 0.65, l)); }
        if a.high_amt != 0.0 { split(a.high_hue, a.high_amt, smooth(0.45, 0.95, l)); }
        unoklab([l, x, y]).map(|v| v.max(0.0))
    }
}

/// Darken or lighten towards the corners. `u`, `v` are 0..=1 across the frame.
pub fn vignette(c: [f32; 3], u: f32, v: f32, amount: f32) -> [f32; 3] {
    let (x, y) = (u - 0.5, v - 0.5);
    let f = smooth(0.12, 0.62, x * x + y * y + 0.06) * amount / 100.0;
    if f < 0.0 { c.map(|p| p * (1.0 + 0.95 * f)) } else { c.map(|p| p + (1.0 - p) * f * 0.9) }
}

/// Repeatable noise in -0.5..=0.5.
pub fn noise(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ seed.wrapping_mul(0xC2B2_AE3D);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    (h ^ (h >> 15)) as f32 / u32::MAX as f32 - 0.5
}
pub fn grain(c: [f32; 3], n: f32, amount: f32) -> [f32; 3] {
    let y = c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2];
    let g = n * amount / 100.0 * 0.3 * (1.0 - (y - 0.45).abs());
    c.map(|v| (v + g).clamp(0.0, 1.0))
}

/// Coffee's own looks: id, name, settings.
pub static LOOKS: LazyLock<Vec<(&'static str, &'static str, Adj)>> = LazyLock::new(|| {
    let a = Adj::default;
    vec![
        ("espresso", "Espresso", Adj { contrast: 28.0, saturation: -12.0, temp: 8.0, blacks: -14.0, shadow_hue: 45.0, shadow_amt: 22.0, high_hue: 75.0, high_amt: 16.0, vignette: -18.0, ..a() }),
        ("latte", "Latte", Adj { contrast: -14.0, temp: 14.0, fade: 26.0, saturation: -10.0, highlights: -16.0, high_hue: 80.0, high_amt: 18.0, ..a() }),
        ("suutei", "Suutei tsai", Adj { exposure: 0.12, contrast: -10.0, fade: 16.0, temp: 9.0, tint: 4.0, vibrance: 10.0, high_hue: 60.0, high_amt: 20.0, ..a() }),
        ("gobi", "Gobi", Adj { temp: 22.0, contrast: 12.0, vibrance: 14.0, high_hue: 70.0, high_amt: 26.0, shadow_hue: 30.0, shadow_amt: 14.0, bands: { let mut b = [[0.0; 3]; 8]; b[5] = [-12.0, -20.0, -12.0]; b[2] = [-14.0, 8.0, 0.0]; b }, ..a() }),
        ("khuvsgul", "Khuvsgul", Adj { temp: -14.0, contrast: 14.0, vibrance: 18.0, shadow_hue: 235.0, shadow_amt: 22.0, bands: { let mut b = [[0.0; 3]; 8]; b[4] = [10.0, 18.0, -6.0]; b[5] = [-8.0, 16.0, -10.0]; b }, ..a() }),
        ("steppe", "Steppe", Adj { contrast: 8.0, vibrance: 10.0, temp: 6.0, bands: { let mut b = [[0.0; 3]; 8]; b[3] = [-22.0, -18.0, 6.0]; b[2] = [-10.0, -6.0, 6.0]; b }, high_hue: 95.0, high_amt: 12.0, ..a() }),
        ("dzud", "Dzud", Adj { exposure: 0.1, temp: -20.0, saturation: -34.0, contrast: 18.0, shadow_hue: 250.0, shadow_amt: 18.0, ..a() }),
        ("blockm", "Block at night", Adj { contrast: 22.0, shadow_hue: 210.0, shadow_amt: 38.0, high_hue: 60.0, high_amt: 34.0, vibrance: 12.0, vignette: -14.0, grain: 10.0, ..a() }),
        ("polaroidish", "Instant", Adj { fade: 38.0, contrast: -6.0, temp: 6.0, tint: -6.0, shadow_hue: 190.0, shadow_amt: 24.0, high_hue: 85.0, high_amt: 20.0, grain: 14.0, ..a() }),
        ("clean", "Clean", Adj { exposure: 0.15, shadows: 18.0, highlights: -14.0, vibrance: 16.0, contrast: 8.0, ..a() }),
        ("mono", "Mono", Adj { bw: true, contrast: 16.0, grain: 8.0, ..a() }),
        ("felt", "Felt", Adj { bw: true, contrast: 42.0, blacks: -20.0, grain: 26.0, vignette: -22.0, ..a() }),
    ]
});
pub fn look(id: &str) -> Option<&'static Adj> { LOOKS.iter().find(|l| l.0 == id).map(|l| &l.2) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn neutral_is_invisible() {
        let p = Prep::new(&Adj::default());
        for i in [0u8, 1, 10, 60, 128, 200, 235, 255] {
            let l = LIN8[i as usize];
            let o = p.px([l; 3], l);
            assert!((o[0] * 255.0 - i as f32).abs() < 1.0, "{i} became {}", o[0] * 255.0);
        }
    }
    #[test]
    fn sliders_go_the_right_way() {
        let y = |a: Adj, i: f32| { let l = to_lin(i); Prep::new(&a).px([l; 3], l)[0] };
        assert!(y(Adj { exposure: 1.0, ..Default::default() }, 0.4) > 0.5);
        assert!(y(Adj { shadows: 80.0, ..Default::default() }, 0.15) > 0.2);
        assert!(y(Adj { highlights: -80.0, ..Default::default() }, 0.9) < 0.85);
        assert!(y(Adj { contrast: 50.0, ..Default::default() }, 0.2) < 0.2 && y(Adj { contrast: 50.0, ..Default::default() }, 0.8) > 0.8);
        let w = Prep::new(&Adj { temp: 50.0, ..Default::default() }).px([0.2; 3], 0.2);
        assert!(w[0] > w[2]);
        let m = Prep::new(&Adj { bw: true, ..Default::default() }).px([0.5, 0.1, 0.1], 0.2);
        assert!((m[0] - m[2]).abs() < 0.02);
    }
}
