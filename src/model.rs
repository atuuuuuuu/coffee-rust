//! The video project: plain data and the edits you can make to it. No drawing, no files.
//! Times are in seconds. The JSON matches Coffee 0.2, so old `.brew` files open here.
use crate::grade::Adj;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const EPS: f64 = 1e-4;
/// key, label, min, max, default
pub const PROPS: &[(&str, &str, f64, f64, f64)] = &[
    ("x", "Position X", -150., 150., 0.), ("y", "Position Y", -150., 150., 0.), ("scale", "Scale", 1., 500., 100.), ("rot", "Rotation", -360., 360., 0.),
    ("opacity", "Opacity", 0., 100., 100.), ("radius", "Corner radius", 0., 100., 0.),
    ("cropL", "Left", 0., 95., 0.), ("cropR", "Right", 0., 95., 0.), ("cropT", "Top", 0., 95., 0.), ("cropB", "Bottom", 0., 95., 0.), ("vol", "Volume", 0., 300., 100.),
    ("exposure", "Exposure", -4., 4., 0.), ("contrast", "Contrast", -100., 100., 0.), ("highlights", "Highlights", -100., 100., 0.), ("shadows", "Shadows", -100., 100., 0.),
    ("temp", "Temperature", -100., 100., 0.), ("tint", "Tint", -100., 100., 0.), ("saturation", "Saturation", -100., 100., 0.), ("vibrance", "Vibrance", -100., 100., 0.), ("fade", "Faded blacks", 0., 100., 0.),
    ("lookAmt", "Look strength", 0., 100., 100.),
    ("blur", "Blur", 0., 100., 0.), ("sharpen", "Sharpen", 0., 100., 0.), ("vignette", "Vignette", -100., 100., 0.), ("grain", "Grain", 0., 100., 0.), ("glow", "Glow", 0., 100., 0.),
    ("rgb", "Colour split", 0., 100., 0.), ("pixel", "Pixelate", 0., 100., 0.), ("wave", "Wave", 0., 100., 0.), ("scan", "Scan lines", 0., 100., 0.), ("poster", "Posterise", 0., 100., 0.),
    ("invert", "Invert", 0., 100., 0.), ("shake", "Shake", 0., 100., 0.), ("bass", "Bass", -24., 24., 0.), ("treble", "Treble", -24., 24., 0.),
    ("keySim", "Tolerance", 0., 100., 35.), ("keySoft", "Edge softness", 0., 100., 15.), ("keySpill", "Spill removal", 0., 100., 50.),
];
pub fn prop(key: &str) -> &'static (&'static str, &'static str, f64, f64, f64) { PROPS.iter().find(|p| p.0 == key).unwrap_or(&PROPS[0]) }
pub const TRANSITIONS: &[(&str, &str)] = &[
    ("none", "None"), ("dissolve", "Dissolve"), ("dip", "Dip to black"), ("flash", "Dip to white"), ("burn", "Film burn"), ("blurx", "Blur through"), ("ink", "Ink"),
    ("wipe", "Wipe right"), ("wipel", "Wipe left"), ("wiped", "Wipe down"), ("wipeu", "Wipe up"), ("diag", "Diagonal"), ("clock", "Clock"), ("iris", "Circle"), ("irisbox", "Box"),
    ("barn", "Barn doors"), ("blinds", "Blinds"), ("checker", "Checkers"), ("blocks", "Random blocks"), ("push", "Push left"), ("pushr", "Push right"), ("pushu", "Push up"), ("pushd", "Push down"),
    ("slide", "Slide left"), ("slider", "Slide right"), ("slideu", "Slide up"), ("slided", "Slide down"), ("zoom", "Zoom in"), ("zoomo", "Zoom out"), ("spin", "Spin"), ("whip", "Whip pan"), ("glitch", "Glitch"),
];
pub const BLENDS: &[&str] = &["normal", "multiply", "screen", "overlay", "add", "darken", "lighten", "difference"];
pub const ASPECTS: &[(&str, u32, u32)] = &[("16:9", 1920, 1080), ("9:16", 1080, 1920), ("1:1", 1080, 1080), ("4:5", 1080, 1350), ("21:9", 2560, 1080), ("4:3", 1440, 1080)];
pub const FONTS: &[&str] = &["Inter", "Inter Black", "Playfair Display", "Caveat", "Courier Prime"];
pub const TEXT_ANIMS: &[(&str, &str)] = &[("none", "None"), ("fade", "Fade"), ("up", "Slide up"), ("left", "Slide in"), ("pop", "Pop"), ("type", "Typewriter")];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
    pub t: f64, pub v: f64, #[serde(default)] pub lin: bool,
    /// How it leaves for the next key: empty is smooth, or in, out, hold, back, bounce.
    #[serde(default, skip_serializing_if = "String::is_empty")] pub ease: String,
}
pub const EASES: &[(&str, &str)] = &[("", "Smooth"), ("lin", "Linear"), ("in", "Ease in"), ("out", "Ease out"), ("hold", "Hold"), ("back", "Overshoot"), ("bounce", "Bounce")];
fn ease(kind: &str, u: f64) -> f64 {
    match kind {
        "in" => u * u * u, "out" => 1. - (1. - u).powi(3), "hold" => 0.,
        "back" => { let x = u - 1.; 1. + 2.70158 * x * x * x + 1.70158 * x * x }
        "bounce" => { let (n, d) = (7.5625, 2.75); let f = |o: f64, a: f64| n * (u - o / d) * (u - o / d) + a; if u < 1. / d { n * u * u } else if u < 2. / d { f(1.5, 0.75) } else if u < 2.5 / d { f(2.25, 0.9375) } else { f(2.625, 0.984375) } }
        _ => u * u * (3. - 2. * u),
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Text {
    pub s: String, pub font: String,
    /// Percent of the frame height.
    pub size: f64,
    pub weight: f64, pub italic: bool, pub color: String,
    /// left, center or right
    pub align: String,
    pub line: f64, pub track: f64,
    /// 0..100
    pub outline: f64,
    pub outline_color: String,
    /// 0..100
    pub shadow: f64,
    #[serde(rename = "box")] pub boxed: bool,
    pub box_color: String, pub anim: String, pub anim_dur: f64,
}
impl Default for Text {
    fn default() -> Self {
        Text { s: "Your text".into(), font: "Inter".into(), size: 9., weight: 700., italic: false, color: "#ffffff".into(), align: "center".into(), line: 1.15, track: 0., outline: 0., outline_color: "#000000".into(), shadow: 40., boxed: false, box_color: "#000000".into(), anim: "none".into(), anim_dur: 0.5 }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trans { #[serde(rename = "type")] pub kind: String, pub dur: f64, #[serde(default)] pub align: String }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind { Video, Audio, Image, Text, Adjust, Shape }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
/// A drawn shape; `w` and `h` are percent of the frame's shorter side.
pub struct Shape { pub kind: String, pub w: f64, pub h: f64, pub color: String }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Clip {
    pub id: String, #[serde(rename = "type")] pub kind: Kind, pub track: String, pub media: Option<String>,
    pub start: f64, pub dur: f64,
    /// Where in the source file the clip starts.
    #[serde(rename = "in")] pub src: f64,
    pub speed: f64, pub fade_in: f64, pub fade_out: f64,
    /// Values that differ from the default in `PROPS`.
    pub p: BTreeMap<String, f64>,
    /// Keyframes. `t` counts from the clip's start.
    pub kf: BTreeMap<String, Vec<Key>>,
    pub look: String, pub blend: String,
    /// fit, fill or blur
    pub fit: String,
    pub flip_h: bool, pub flip_v: bool,
    /// Green screen colour as #rrggbb.
    pub key: Option<String>,
    /// Transition from the clip before.
    pub tr: Option<Trans>,
    pub text: Option<Text>, pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")] pub shape: Option<Shape>,
    /// Another clip whose position, scale and rotation this one follows.
    #[serde(skip_serializing_if = "Option::is_none")] pub parent: Option<String>,
    /// Colours copied over from the photo editor.
    #[serde(skip_serializing_if = "Option::is_none")] pub grade: Option<Adj>,
}
impl Default for Clip {
    fn default() -> Self {
        Clip { id: uid(), kind: Kind::Video, track: String::new(), media: None, start: 0., dur: 4., src: 0., speed: 1., fade_in: 0., fade_out: 0., p: Default::default(), kf: Default::default(), look: "none".into(), blend: "normal".into(), fit: "fit".into(), flip_h: false, flip_v: false, key: None, tr: None, text: None, name: None, shape: None, parent: None, grade: None }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Media { pub id: String, pub path: String, pub name: String, pub kind: String, pub dur: f64, pub w: u32, pub h: u32, pub has_audio: bool }
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Track { pub id: String, /** v or a */ pub kind: String, pub name: String, pub mute: bool, pub hide: bool, pub lock: bool, pub solo: bool, pub text: bool, pub auto: bool }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub v: u32, pub name: String, pub w: u32, pub h: u32, pub fps: f64, pub bg: String, pub main: String,
    pub media: Vec<Media>, pub markers: Vec<f64>, pub clips: Vec<Clip>,
    /// Top track first.
    pub tracks: Vec<Track>,
    /// Anything this version does not know, kept so saving never loses it.
    #[serde(flatten)] pub other: BTreeMap<String, serde_json::Value>,
}
impl Default for Project {
    fn default() -> Self {
        let t = |id: &str, kind: &str, text| Track { id: id.into(), kind: kind.into(), name: id.to_uppercase(), text, ..Default::default() };
        Project { v: 1, name: "Untitled".into(), w: 1920, h: 1080, fps: 30., bg: "#000000".into(), main: "v1".into(), media: vec![], markers: vec![], clips: vec![], tracks: vec![t("t1", "v", true), t("v2", "v", false), t("v1", "v", false), t("a1", "a", false), t("a2", "a", false)], other: Default::default() }
    }
}

pub fn uid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0);
    format!("{:x}{:x}", t, N.fetch_add(1, Ordering::Relaxed))
}
/// "#rrggbb" to bytes, black when it is not that.
pub fn hex(s: &str) -> [u8; 3] {
    let n = s.strip_prefix('#').filter(|h| h.len() == 6).and_then(|h| u32::from_str_radix(h, 16).ok()).unwrap_or(0);
    [(n >> 16) as u8, (n >> 8) as u8, n as u8]
}

impl Clip {
    pub fn end(&self) -> f64 { self.start + self.dur }
    /// Has source time that can run out.
    pub fn timed(&self) -> bool { matches!(self.kind, Kind::Video | Kind::Audio) }
    /// A property's value `lt` seconds into the clip, keyframes included.
    pub fn val(&self, key: &str, lt: f64) -> f64 {
        if let Some(k) = self.kf.get(key).filter(|k| !k.is_empty()) {
            if lt <= k[0].t { return k[0].v; }
            for w in k.windows(2) {
                if lt < w[1].t {
                    let mut u = (lt - w[0].t) / (w[1].t - w[0].t);
                    if !w[0].lin { u = ease(&w[0].ease, u); }
                    return w[0].v + (w[1].v - w[0].v) * u;
                }
            }
            return k[k.len() - 1].v;
        }
        self.p.get(key).copied().unwrap_or_else(|| prop(key).4)
    }
    fn shift_keys(&mut self, d: f64) { for k in self.kf.values_mut().flatten() { k.t -= d; } }
    /// 0..=1 from the fade in and fade out handles.
    pub fn fade_at(&self, lt: f64) -> f64 {
        let mut f = 1f64;
        if self.fade_in > 0. { f = f.min((lt / self.fade_in).clamp(0., 1.)); }
        if self.fade_out > 0. { f = f.min(((self.dur - lt) / self.fade_out).clamp(0., 1.)); }
        f
    }
    /// All colour settings at one moment: sliders, look and any copied photo grade.
    pub fn adj(&self, lt: f64) -> Adj {
        let g = |k| self.val(k, lt) as f32;
        let own = Adj { exposure: g("exposure"), contrast: g("contrast"), highlights: g("highlights"), shadows: g("shadows"), temp: g("temp"), tint: g("tint"), saturation: g("saturation"), vibrance: g("vibrance"), fade: g("fade"), vignette: g("vignette"), grain: g("grain"), ..Default::default() };
        let mut a = match crate::grade::look(&self.look) { Some(l) => own.with_look(l, g("lookAmt") / 100.), None => own };
        if let Some(p) = &self.grade { a = Adj { curve: p.curve.clone(), ..a.with_look(p, 1.) }; }
        a
    }
}

/// A clip that is on screen, bottom layer first.
#[derive(Clone, Debug)]
pub struct Layer<'a> {
    pub clip: &'a Clip,
    /// Seconds since the clip started. Can be below 0 or past the end during a transition.
    pub lt: f64,
    pub tr: Option<LayerTr<'a>>,
}
#[derive(Clone, Copy, Debug)]
pub struct LayerTr<'a> {
    pub kind: &'a str,
    /// 0..=1
    pub u: f64,
    /// True for the clip that is arriving.
    pub incoming: bool,
    /// Nothing comes before this clip, so it appears out of the background.
    pub solo: bool,
}

impl Project {
    pub fn q(&self, t: f64) -> f64 { (t * self.fps).round() / self.fps }
    pub fn frame(&self) -> f64 { 1. / self.fps }
    pub fn clip(&self, id: &str) -> Option<&Clip> { self.clips.iter().find(|c| c.id == id) }
    pub fn clip_mut(&mut self, id: &str) -> Option<&mut Clip> { self.clips.iter_mut().find(|c| c.id == id) }
    pub fn media_of(&self, c: &Clip) -> Option<&Media> { let id = c.media.as_ref()?; self.media.iter().find(|m| &m.id == id) }
    pub fn duration(&self) -> f64 { self.clips.iter().fold(0., |m, c| m.max(c.end())) }
    /// Indexes of a track's clips in time order.
    pub fn on_track(&self, track: &str) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.clips.len()).filter(|&i| self.clips[i].track == track).collect();
        v.sort_by(|&a, &b| self.clips[a].start.total_cmp(&self.clips[b].start));
        v
    }
    /// The track where clips always sit end to end.
    pub fn main_track(&self) -> Option<String> {
        self.tracks.iter().find(|t| t.id == self.main && t.kind == "v").or_else(|| self.tracks.iter().filter(|t| t.kind == "v" && !t.text).next_back()).map(|t| t.id.clone())
    }
    /// Position in the source file, `lt` seconds into the clip.
    pub fn src_time(&self, c: &Clip, lt: f64) -> f64 {
        let end = self.media_of(c).filter(|m| m.dur > 0.).map_or(1e9, |m| (m.dur - 0.001).max(0.));
        (c.src + lt * c.speed).clamp(0., end)
    }
    pub fn free_at(&self, track: &str, s: f64, d: f64, skip: &str) -> bool { !self.clips.iter().any(|c| c.track == track && c.id != skip && c.start < s + d - EPS && c.end() > s + EPS) }
    pub fn add_track(&mut self, kind: &str, text: bool) -> String {
        let l = if kind == "a" { 'A' } else if text { 'T' } else { 'V' };
        let n = self.tracks.iter().filter_map(|t| t.name.strip_prefix(l)?.parse::<u32>().ok()).max().unwrap_or(0) + 1;
        let t = Track { id: uid(), kind: kind.into(), name: format!("{l}{n}"), text, ..Default::default() };
        let id = t.id.clone();
        if kind == "a" { self.tracks.push(t) } else { self.tracks.insert(0, t) }
        id
    }

    pub fn set_val(&mut self, id: &str, key: &str, v: f64, lt: f64) {
        let (_, _, lo, hi, def) = *prop(key);
        let (v, t, half) = (v.clamp(lo, hi), self.q(lt), 0.5 / self.fps);
        let Some(c) = self.clip_mut(id) else { return };
        match c.kf.get_mut(key) {
            Some(k) if !k.is_empty() => match k.iter_mut().find(|k| (k.t - lt).abs() < half) {
                Some(k) => k.v = v,
                None => { k.push(Key { t, v, lin: false, ease: String::new() }); k.sort_by(|a, b| a.t.total_cmp(&b.t)); }
            },
            _ if v == def => { c.p.remove(key); }
            _ => { c.p.insert(key.into(), v); }
        }
    }
    pub fn has_key(&self, c: &Clip, key: &str, lt: f64) -> bool { c.kf.get(key).is_some_and(|k| k.iter().any(|k| (k.t - lt).abs() < 0.5 / self.fps)) }
    pub fn toggle_key(&mut self, id: &str, key: &str, lt: f64) {
        let (t, half) = (self.q(lt), 0.5 / self.fps);
        let Some(c) = self.clip_mut(id) else { return };
        let v = c.val(key, lt);
        let k = c.kf.entry(key.into()).or_default();
        let n = k.len();
        k.retain(|k| (k.t - lt).abs() >= half);
        if k.len() == n { k.push(Key { t, v, lin: false, ease: String::new() }); k.sort_by(|a, b| a.t.total_cmp(&b.t)); }
        if k.is_empty() { c.kf.remove(key); self.set_val(id, key, v, lt); }
    }

    /// Cut a clip in two. Returns the id of the right half.
    pub fn split(&mut self, id: &str, t: f64) -> Option<String> {
        let t = self.q(t);
        let c = self.clip_mut(id)?;
        if t <= c.start + EPS || t >= c.end() - EPS { return None; }
        let d = t - c.start;
        let mut b = c.clone();
        b.id = uid(); b.start = t; b.dur = c.dur - d;
        if b.timed() { b.src += d * c.speed; }
        b.shift_keys(d);
        b.fade_in = 0.; b.tr = None;
        c.fade_out = 0.; c.dur = d;
        let id = b.id.clone();
        self.clips.push(b);
        Some(id)
    }
    /// Move one edge to time `t`. On the main track everything after moves along with it.
    pub fn trim(&mut self, id: &str, left: bool, t: f64) {
        let Some(c) = self.clip(id).cloned() else { return };
        let (t, min) = (self.q(t), self.frame());
        let magnet = self.main_track().as_deref() == Some(&c.track);
        let around = self.on_track(&c.track);
        let at = around.iter().position(|&i| self.clips[i].id == id).unwrap_or(0);
        let mdur = self.media_of(&c).map(|m| m.dur).filter(|_| c.timed());
        let mut n = c.clone();
        if left {
            let mut d = (t - c.start).min(c.dur - min);
            if c.timed() { d = d.max(-c.src / c.speed); }
            if !magnet { d = d.max(-c.start).max(if at > 0 { self.clips[around[at - 1]].end() - c.start } else { f64::MIN }); }
            if c.timed() { n.src = (n.src + d * c.speed).max(0.); }
            n.dur -= d; n.shift_keys(d);
            if !magnet { n.start += d; }
        } else {
            n.dur = (t - c.start).max(min);
            if let Some(m) = mdur { n.dur = n.dur.min(((m - c.src) / c.speed).max(min)); }
            if !magnet { if let Some(&i) = around.get(at + 1) { n.dur = n.dur.min(self.clips[i].start - c.start); } }
        }
        if let Some(c) = self.clip_mut(id) { *c = n; }
        if magnet { self.pack(); }
    }
    /// Close every gap on the main track.
    pub fn pack(&mut self) {
        let Some(m) = self.main_track() else { return };
        let mut t = 0.;
        for i in self.on_track(&m) { self.clips[i].start = self.q(t); t = self.clips[i].end(); }
    }
    /// After dropping a clip on the main track, slot it in before the first clip whose middle is past it.
    pub fn arrange(&mut self, id: &str) {
        let Some(m) = self.main_track() else { return };
        let mut order = self.on_track(&m);
        let Some(at) = order.iter().position(|&i| self.clips[i].id == id) else { return };
        let me = order.remove(at);
        let to = order.iter().position(|&i| self.clips[i].start + self.clips[i].dur / 2. > self.clips[me].start).unwrap_or(order.len());
        order.insert(to, me);
        let mut t = 0.;
        for i in order { self.clips[i].start = self.q(t); t = self.clips[i].end(); }
    }
    pub fn remove(&mut self, ids: &[String], ripple: bool) {
        let mut dead: Vec<Clip> = self.clips.iter().filter(|c| ids.contains(&c.id)).cloned().collect();
        dead.sort_by(|a, b| b.start.total_cmp(&a.start));
        self.clips.retain(|c| !ids.contains(&c.id));
        if ripple { for d in &dead { for c in &mut self.clips { if c.track == d.track && c.start >= d.end() - EPS { c.start -= d.dur; } } } }
        self.pack();
    }
    pub fn set_speed(&mut self, id: &str, s: f64) {
        let s = s.clamp(0.1, 10.);
        let Some(c) = self.clip(id).cloned() else { return };
        let dur = self.q(c.dur * c.speed / s).max(self.frame());
        let (grow, end, k) = (dur - c.dur, c.end(), dur / c.dur);
        if let Some(c) = self.clip_mut(id) { c.speed = s; c.dur = dur; for f in c.kf.values_mut().flatten() { f.t *= k; } }
        let hit = self.clips.iter().any(|o| o.id != id && o.track == c.track && o.start >= end - EPS && o.start < end + grow - EPS);
        if hit { for o in &mut self.clips { if o.id != id && o.track == c.track && o.start >= end - EPS { o.start += grow; } } }
        self.pack();
    }

    pub fn prev_of(&self, c: &Clip) -> Option<&Clip> { self.clips.iter().find(|o| o.track == c.track && o.id != c.id && (o.end() - c.start).abs() < 0.5 / self.fps) }
    pub fn next_of(&self, c: &Clip) -> Option<&Clip> { self.clips.iter().find(|o| o.track == c.track && o.id != c.id && (o.start - c.end()).abs() < 0.5 / self.fps) }
    /// A clip's transition: the clip before it, how long it runs, and how much of it is before the cut.
    pub fn trans_of<'a>(&'a self, c: &Clip) -> Option<(Option<&'a Clip>, f64, f64)> {
        let t = c.tr.as_ref().filter(|t| t.kind != "none" && t.dur > 0.)?;
        let p = self.prev_of(c);
        let d = t.dur.min(c.dur).min(p.map_or(1e9, |p| p.dur));
        Some((p, d, if p.is_some() && t.align == "center" { d / 2. } else { 0. }))
    }
    pub fn layers_at(&self, t: f64) -> Vec<Layer<'_>> {
        let mut out = vec![];
        for tk in self.tracks.iter().rev().filter(|t| t.kind == "v" && !t.hide) {
            let on = || self.clips.iter().filter(|c| c.track == tk.id);
            let tr = on().find_map(|c| { let (p, d, pre) = self.trans_of(c)?; let u = (t - c.start + pre) / d; (u >= -EPS && u < 1.).then_some((c, p, u.clamp(0., 1.))) });
            if let Some((c, p, u)) = tr {
                let kind = c.tr.as_ref().map_or("none", |t| t.kind.as_str());
                if let Some(p) = p { out.push(Layer { clip: p, lt: t - p.start, tr: Some(LayerTr { kind, u, incoming: false, solo: false }) }); }
                out.push(Layer { clip: c, lt: t - c.start, tr: Some(LayerTr { kind, u, incoming: true, solo: p.is_none() }) });
            } else if let Some(c) = on().find(|c| t >= c.start - EPS && t < c.end() - EPS) { out.push(Layer { clip: c, lt: t - c.start, tr: None }); }
        }
        out
    }
    pub fn audible(&self, c: &Clip) -> bool {
        c.timed() && self.media_of(c).is_some_and(|m| m.has_audio) && self.tracks.iter().find(|t| t.id == c.track).is_some_and(|t| !t.mute && (t.solo || !self.tracks.iter().any(|t| t.solo)))
    }
    /// Volume of a clip at project time `t`: slider, fades and equal-power crossfades. 0 when silent.
    pub fn gain_at(&self, c: &Clip, t: f64) -> f64 {
        let lt = t - c.start;
        let own = self.trans_of(c);
        let next = self.next_of(c).and_then(|n| self.trans_of(n));
        if lt < -own.map_or(0., |o| o.2) - EPS || lt >= c.dur + next.map_or(0., |n| n.1 - n.2) { return 0.; }
        let mut g = c.val("vol", lt.clamp(0., c.dur)) / 100. * c.fade_at(lt);
        let half = std::f64::consts::FRAC_PI_2;
        if let Some((Some(_), d, pre)) = own { let x = (lt + pre) / d; if x < 1. { g *= (x.clamp(0., 1.) * half).sin(); } }
        if let Some((_, d, pre)) = next { let x = (lt - c.dur + pre) / d; if x > 0. { g *= (x.clamp(0., 1.) * half).cos(); } }
        g
    }

    pub fn to_json(&self) -> String { serde_json::to_string(self).unwrap_or_default() }
    /// Read a project file. Values that would break the app are pulled back into range.
    pub fn from_json(s: &str) -> Result<Project, String> {
        let raw: serde_json::Value = serde_json::from_str(s).map_err(|_| "Not a Coffee project file")?;
        if !raw["clips"].is_array() || !raw["tracks"].is_array() { return Err("Not a Coffee project file".into()); }
        if raw["v"].as_u64().unwrap_or(1) > 1 { return Err("This project was made with a newer version".into()); }
        let mut p: Project = serde_json::from_value(raw).map_err(|e| format!("This project file is damaged: {e}"))?;
        p.w = p.w.clamp(16, 7680) & !1; p.h = p.h.clamp(16, 7680) & !1;
        p.fps = if p.fps.is_finite() { p.fps.clamp(1., 120.) } else { 30. };
        if p.tracks.is_empty() { p.tracks = Project::default().tracks; }
        let (tracks, media) = (p.tracks.clone(), p.media.clone());
        p.clips.retain(|c| c.dur > 0. && c.start >= 0. && c.speed > 0. && tracks.iter().any(|t| t.id == c.track) && (matches!(c.kind, Kind::Text | Kind::Adjust) || c.kind == Kind::Shape && c.shape.is_some() || c.media.as_ref().is_some_and(|id| media.iter().any(|m| &m.id == id))));
        for c in &mut p.clips {
            c.speed = c.speed.clamp(0.1, 10.); c.src = c.src.max(0.);
            if c.kind == Kind::Text && c.text.is_none() { c.text = Some(Text::default()); }
            c.p.retain(|k, _| PROPS.iter().any(|p| p.0 == k)); c.kf.retain(|k, v| !v.is_empty() && PROPS.iter().any(|p| p.0 == k));
            for (k, v) in &mut c.p { let q = prop(k); *v = v.clamp(q.2, q.3); }
        }
        Ok(p)
    }
}

pub fn parse_srt(s: &str) -> Vec<(f64, f64, String)> {
    let tm = |x: &str| -> Option<f64> { let x = x.trim().split(' ').next()?.replace(',', "."); x.split(':').try_fold(0., |a, p| Some(a * 60. + p.parse::<f64>().ok()?)) };
    s.replace('\r', "").split("\n\n").filter_map(|b| {
        let l: Vec<&str> = b.lines().collect();
        let i = l.iter().position(|l| l.contains("-->"))?;
        let (a, z) = l[i].split_once("-->")?;
        let (a, z, t) = (tm(a)?, tm(z)?, l[i + 1..].join("\n").trim().to_string());
        (z > a && !t.is_empty()).then_some((a, z, t))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn proj(n: usize) -> Project {
        let mut p = Project::default();
        p.media.push(Media { id: "m".into(), kind: "video".into(), dur: 10., w: 640, h: 360, has_audio: true, ..Default::default() });
        for i in 0..n { p.clips.push(Clip { id: format!("c{i}"), track: "v1".into(), media: Some("m".into()), start: i as f64 * 4., dur: 4., src: 1., ..Default::default() }); }
        p
    }
    #[test]
    fn split_and_trim_keep_the_picture_in_place() {
        let mut p = proj(2);
        let r = p.split("c0", 1.5).unwrap();
        assert_eq!((p.clip("c0").unwrap().dur, p.clip(&r).unwrap().src, p.clip(&r).unwrap().dur), (1.5, 2.5, 2.5));
        p.trim(&r, true, 2.5);
        assert_eq!((p.clip(&r).unwrap().src, p.clip(&r).unwrap().start, p.clip("c1").unwrap().start), (3.5, 1.5, 3.0));
        p.trim("c1", false, 100.);
        assert_eq!(p.clip("c1").unwrap().dur, 9.);
        assert!(p.split("c0", 0.).is_none());
    }
    #[test]
    fn main_track_never_has_gaps() {
        let mut p = proj(3);
        p.remove(&["c1".into()], false);
        assert_eq!(p.clip("c2").unwrap().start, 4.);
        p.clip_mut("c2").unwrap().start = 0.;
        p.arrange("c2");
        assert_eq!((p.clip("c2").unwrap().start, p.clip("c0").unwrap().start), (0., 4.));
        p.set_speed("c2", 2.);
        assert_eq!((p.clip("c2").unwrap().dur, p.clip("c0").unwrap().start), (2., 2.));
    }
    #[test]
    fn keyframes_and_transitions() {
        let mut p = proj(2);
        p.toggle_key("c0", "scale", 0.); p.set_val("c0", "scale", 200., 2.);
        assert_eq!(p.clip("c0").unwrap().val("scale", 1.), 150.);
        p.clip_mut("c1").unwrap().tr = Some(Trans { kind: "dissolve".into(), dur: 1., align: "center".into() });
        let l = p.layers_at(4.);
        assert_eq!((l.len(), l[1].tr.unwrap().u), (2, 0.5));
        let (a, b) = (p.gain_at(p.clip("c0").unwrap(), 4.), p.gain_at(p.clip("c1").unwrap(), 4.));
        assert!((a * a + b * b - 1.).abs() < 1e-6);
        assert_eq!(Project::from_json(&p.to_json()).unwrap(), p);
        assert!(Project::from_json("{}").is_err());
    }
    #[test]
    fn every_ease_starts_and_ends_on_its_keys() {
        for (e, _) in EASES { if *e == "lin" { continue; } assert!(ease(e, 0.).abs() < 1e-9 && (*e == "hold" || (ease(e, 1.) - 1.).abs() < 1e-6), "{e}"); }
    }
    #[test]
    fn srt() { assert_eq!(parse_srt("1\r\n00:00:01,500 --> 00:00:03,000\r\nСайн уу\r\n"), vec![(1.5, 3., "Сайн уу".into())]); }
}
