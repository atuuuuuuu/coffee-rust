//! Reading files through ffmpeg: what is inside, decoded frames, thumbnails, sound.
use crate::model::{Clip, Media, Project};
use rayon::prelude::*;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel, sync_channel};
use std::sync::{Arc, LazyLock, Mutex, Once};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

pub const RATE: u32 = 48000;

pub fn ffmpeg() -> PathBuf {
    if let Some(p) = std::env::var_os("COFFEE_FFMPEG").filter(|p| !p.is_empty()) { return p.into(); }
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        for p in [dir.join(name), dir.join("../Resources").join(name)] { if p.is_file() { return p; } }
    }
    name.into()
}
pub(crate) fn cmd() -> Command {
    let mut c = Command::new(ffmpeg());
    c.args(["-hide_banner", "-nostdin"]).stdin(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
    c
}
/// Without `file:` a name with a colon in it is taken for a network address.
pub(crate) fn url(p: &Path) -> OsString { let mut s = OsString::from("file:"); s.push(p); s }
pub(crate) fn no_ffmpeg(e: std::io::Error) -> String { format!("Could not start ffmpeg, which Coffee needs for video: {e}") }

pub fn cache_dir() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(d) = var("COFFEE_CACHE") { return d; }
    let home = || var("HOME").unwrap_or_else(std::env::temp_dir);
    let base = if cfg!(target_os = "macos") { home().join("Library/Caches") } else if cfg!(windows) { var("LOCALAPPDATA").unwrap_or_else(std::env::temp_dir) } else { var("XDG_CACHE_HOME").unwrap_or_else(|| home().join(".cache")) };
    base.join("Coffee")
}

/// Everything decoding needs to know about a file.
#[derive(Clone, Debug)]
pub(crate) struct Info { pub media: Media, pub alpha: bool, rgb: bool, matrix: &'static str, full: bool, /** 1 HLG, 2 PQ */ hdr: u8, /** first sound track has one channel */ mono: bool, start: f64, fps: f64, big: bool }

/// Commas inside brackets do not split.
fn fields(s: &str) -> Vec<&str> {
    let (mut out, mut depth, mut from) = (vec![], 0, 0);
    for (i, b) in s.bytes().enumerate() {
        match b { b'(' | b'[' => depth += 1, b')' | b']' => depth -= 1, b',' if depth == 0 => { out.push(s[from..i].trim()); from = i + 1; } _ => {} }
    }
    out.push(s[from..].trim());
    out
}
fn clock(s: &str) -> Option<f64> { s.trim().split(':').try_fold(0., |a, p| Some(a * 60. + p.parse::<f64>().ok()?)) }
fn after<'a>(s: &'a str, key: &str) -> Option<&'a str> { Some(&s[s.find(key)? + key.len()..]) }

fn parse(log: &str) -> Info {
    let mut i = Info { media: Media::default(), alpha: false, rgb: false, matrix: "bt601", full: false, hdr: 0, mono: false, start: 0., fps: 30., big: false };
    let (mut still, mut in_video) = (false, false);
    for l in log.lines().map(str::trim) {
        if let Some(r) = l.strip_prefix("Input #0, ") { let f = r.split(", from ").next().unwrap_or(""); still = f.contains("_pipe") || f.starts_with("image2"); }
        else if let Some(r) = l.strip_prefix("Duration: ") {
            for f in fields(r) { if let Some(s) = f.strip_prefix("start: ") { i.start = s.parse().unwrap_or(0.); } else if let Some(d) = clock(f) { i.media.dur = d; } }
        } else if l.starts_with("Stream #") {
            in_video = false;
            if l.contains(": Audio: ") { if !i.media.has_audio { i.mono = l.contains(" Hz, mono") || l.contains(" Hz, 1 channels"); } i.media.has_audio = true; }
            let Some(v) = after(l, ": Video: ").filter(|_| i.media.w == 0 && !l.contains("(attached pic)")) else { continue };
            let f = fields(v);
            let Some((at, w, h)) = f.iter().enumerate().skip(1).find_map(|(n, s)| { let (w, h) = s.split(' ').next()?.split_once('x')?; Some((n, w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)) }) else { continue };
            in_video = true;
            (i.media.w, i.media.h) = (w, h);
            i.big = w * h > 1920 * 1088;
            let pix = if at > 1 { f[1] } else { "" };
            let name = pix.split('(').next().unwrap_or("");
            i.rgb = ["rgb", "bgr", "gbr", "argb", "abgr", "pal8", "gray", "mono", "ya", "0rgb", "0bgr"].iter().any(|p| name.starts_with(p));
            i.alpha = ["yuva", "rgba", "argb", "abgr", "bgra", "gbrap", "ya8", "ya16", "pal8", "ayuv"].iter().any(|p| name.starts_with(p));
            i.full = name.starts_with("yuvj") || pix.contains("(pc");
            // "tv, smpte170m/bt709/bt709, progressive": matrix, primaries and transfer, or one name when all agree
            let mat = pix.split(['(', ')', ',']).skip(1).map(|t| t.trim().split('/').next().unwrap_or("")).find(|t| ["bt709", "bt2020nc", "bt2020c", "smpte240m", "bt470bg", "smpte170m", "fcc"].contains(t));
            i.matrix = match mat { Some("bt709") => "bt709", Some("bt2020nc" | "bt2020c") => "bt2020", Some("smpte240m") => "smpte240m", Some(_) => "bt601", None if h >= 720 || w >= 1280 => "bt709", None => "bt601" };
            i.hdr = if pix.contains("arib-std-b67") { 1 } else if pix.contains("smpte2084") { 2 } else { 0 };
            if let Some((a, b)) = after(l, "SAR ").and_then(|s| s.split(' ').next()).and_then(|s| s.split_once(':')) {
                let (a, b) = (a.parse().unwrap_or(1.), b.trim_end_matches([']', ',']).parse().unwrap_or(1.));
                if a > 0. && b > 0. { i.media.w = (w as f64 * a / b).round().max(1.) as u32; }
            }
            if let Some(r) = f.iter().find_map(|s| s.strip_suffix(" fps")?.trim_end_matches('k').parse::<f64>().ok()).filter(|r| *r > 0.) { i.fps = r; }
        } else if in_video && let Some(r) = after(l, "rotation of ").or_else(|| l.strip_prefix("rotate").and_then(|r| after(r, ": "))) {
            let deg: f64 = r.split(' ').next().and_then(|d| d.parse().ok()).unwrap_or(0.);
            if (deg / 90.).round() as i32 % 2 != 0 { std::mem::swap(&mut i.media.w, &mut i.media.h); }
            in_video = false; // both forms can appear for one stream
        }
    }
    i.media.kind = if i.media.w == 0 { "audio" } else if still { "image" } else { "video" }.into();
    if still { i.media.dur = 0.; i.media.has_audio = false; }
    i
}
fn stamp(p: &Path) -> Option<(SystemTime, u64)> { let m = fs::metadata(p).ok()?; Some((m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len())) }

pub(crate) fn info(path: &Path) -> Result<Info, String> {
    type Known = HashMap<PathBuf, ((SystemTime, u64), Info)>;
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Default::default);
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let st = stamp(path).ok_or_else(|| format!("Could not find {name}"))?;
    if let Some((s, i)) = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get(path) { if *s == st { return Ok(i.clone()); } }
    let out = cmd().arg("-i").arg(url(path)).output().map_err(no_ffmpeg)?;
    let mut i = parse(&String::from_utf8_lossy(&out.stderr));
    if i.media.w == 0 && !i.media.has_audio { return Err(format!("{name} has no picture or sound that Coffee can read")); }
    if i.media.kind == "image" {
        // ffmpeg ignores the way a photo was held, the image reader does not
        if let Ok((w, h)) = image_size(path) { (i.media.w, i.media.h) = (w, h); }
    } else if i.media.dur <= 0. {
        // recordings from a browser have no length written in them, so count
        let out = cmd().arg("-i").arg(url(path)).args(["-map", "0", "-c", "copy", "-f", "null", "-"]).output().map_err(no_ffmpeg)?;
        let log = String::from_utf8_lossy(&out.stderr);
        i.media.dur = log.rfind("time=").and_then(|p| clock(log[p + 5..].split(' ').next()?)).unwrap_or(0.);
    }
    i.media.id = crate::model::uid(); i.media.path = path.to_string_lossy().into_owned(); i.media.name = name;
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).insert(path.into(), (st, i.clone()));
    Ok(i)
}
pub fn probe(path: &Path) -> Result<Media, String> { let mut m = info(path)?.media; m.id = crate::model::uid(); Ok(m) }

/// Straight alpha, sRGB.
#[derive(Clone, Debug, Default)]
pub struct Frame { pub w: usize, pub h: usize, pub px: Vec<[u8; 4]> }

fn decoder(path: &Path) -> Result<image::ImageReader<BufReader<File>>, String> { image::ImageReader::open(path).and_then(|r| r.with_guessed_format()).map_err(|e| e.to_string()) }
fn image_size(path: &Path) -> Result<(u32, u32), String> {
    use image::{ImageDecoder, metadata::Orientation::*};
    let mut d = decoder(path)?.into_decoder().map_err(|e| e.to_string())?;
    let (w, h) = d.dimensions();
    Ok(match d.orientation() { Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH) => (h, w), _ => (w, h) })
}
/// A picture file the right way up, at most `edge` on its long side.
pub(crate) fn still(path: &Path, edge: u32) -> Result<Frame, String> {
    use image::{DynamicImage, ImageDecoder};
    let read = || -> Result<DynamicImage, String> {
        let mut d = decoder(path)?.into_decoder().map_err(|e| e.to_string())?;
        let o = d.orientation().ok();
        let mut i = DynamicImage::from_decoder(d).map_err(|e| e.to_string())?;
        if let Some(o) = o { i.apply_orientation(o); }
        Ok(i)
    };
    match read() {
        Ok(i) => {
            let i = if i.width().max(i.height()) > edge { i.thumbnail(edge, edge) } else { i }.into_rgba8();
            Ok(Frame { w: i.width() as usize, h: i.height() as usize, px: i.pixels().map(|p| p.0).collect() })
        }
        Err(_) => { // formats only ffmpeg knows
            let m = info(path)?.media;
            let k = (edge as f64 / m.w.max(m.h).max(1) as f64).min(1.);
            let (w, h) = (((m.w as f64 * k) as usize).max(1), ((m.h as f64 * k) as usize).max(1));
            grab(path, 0., w, h)
        }
    }
}

/// HLG or PQ to ordinary sRGB. Everything up to white is kept, brighter than that rolls off.
fn tone_map(px: &mut [[u8; 4]], kind: u8) {
    static IN: LazyLock<[[f32; 256]; 2]> = LazyLock::new(|| {
        let hlg = |v: f32| if v <= 0.5 { v * v / 3. } else { (((v - 0.559_910_7) / 0.178_832_77).exp() + 0.284_668_92) / 12. };
        let pq = |v: f32| { let p = v.powf(1. / 78.84375); ((p - 0.8359375).max(0.) / (18.851_563 - 18.6875 * p)).powf(1. / 0.159_301_76) * 10000. / 203. };
        [std::array::from_fn(|i| hlg(i as f32 / 255.)), std::array::from_fn(|i| pq(i as f32 / 255.))]
    });
    static OUT: LazyLock<Vec<u8>> = LazyLock::new(|| (0..4096).map(|i| {
        let x = (i as f32 / 4095.).powi(2) * 8.;
        let y = if x < 0.6 { x } else { 0.6 + 0.4 * (1. - (-(x - 0.6) / 0.4).exp()) };
        (crate::grade::to_srgb(y) * 255. + 0.5) as u8
    }).collect());
    let t = &IN[kind as usize - 1];
    px.par_chunks_mut(8192).for_each(|r| for p in r {
        let mut c = [t[p[0] as usize], t[p[1] as usize], t[p[2] as usize]];
        if kind == 1 { let y = (0.2627 * c[0] + 0.678 * c[1] + 0.0593 * c[2]).max(1e-6).powf(0.2) * 1000. / 203.; c = c.map(|v| v * y); }
        let m = [1.6605 * c[0] - 0.5876 * c[1] - 0.0728 * c[2], -0.1246 * c[0] + 1.1329 * c[1] - 0.0083 * c[2], -0.0182 * c[0] - 0.1006 * c[1] + 1.1187 * c[2]];
        for i in 0..3 { p[i] = OUT[((m[i].max(0.) / 8.).sqrt() * 4095.).min(4095.) as usize]; }
    });
}

impl Info {
    fn filter(&self, w: usize, h: usize) -> String {
        let c = if self.rgb { String::new() } else { format!(":in_color_matrix={}:in_range={}:out_range=pc", self.matrix, if self.full { "pc" } else { "tv" }) };
        // without full_chroma_int every colour comes out about 2 levels too dark
        format!("scale={w}:{h}:flags=bicubic+full_chroma_int{c},format=rgba")
    }
}
fn decode_cmd(path: &Path, from: f64, i: &Info) -> Command {
    let mut c = cmd();
    if cfg!(target_os = "macos") && i.big { c.args(["-hwaccel", "videotoolbox"]); }
    if from > 0. { c.args(["-ss", &format!("{from:.6}")]); }
    c.arg("-i").arg(url(path)).args(["-map", "0:V:0", "-an", "-sn", "-dn"]);
    c
}
/// One frame, for thumbnails and odd picture formats.
fn grab(path: &Path, at: f64, w: usize, h: usize) -> Result<Frame, String> {
    let i = info(path)?;
    let out = decode_cmd(path, at, &i).args(["-frames:v", "1", "-vf", &i.filter(w, h), "-f", "rawvideo", "-v", "error", "pipe:1"]).stderr(Stdio::null()).output().map_err(no_ffmpeg)?;
    if out.stdout.len() < w * h * 4 { return Err(format!("Could not read a picture from {}", i.media.name)); }
    let mut px = vec![[0; 4]; w * h];
    px.as_flattened_mut().copy_from_slice(&out.stdout[..w * h * 4]);
    if i.hdr > 0 { tone_map(&mut px, i.hdr); }
    Ok(Frame { w, h, px })
}

/// `n` pictures spread evenly over the file, each `h` tall.
pub fn thumbs(path: &Path, dur: f64, n: usize, h: usize) -> Vec<Frame> {
    let Ok(m) = probe(path) else { return vec![] };
    if n == 0 || h == 0 || m.w == 0 { return vec![]; }
    let w = ((h as f64 * m.w as f64 / m.h as f64).round() as usize).max(1);
    if m.kind == "image" {
        let Ok(f) = still(path, 2048) else { return vec![] };
        return vec![resize(&f, w, h); n];
    }
    let at = |i: usize| (i as f64 + 0.5) * dur / n as f64;
    if dur / (n as f64) < 1.5 {
        let Ok(mut s) = Source::open(path, w, h) else { return vec![] };
        return (0..n).map(|i| (*s.get(at(i))).clone()).collect();
    }
    let (next, out) = (Mutex::new(0..n), Mutex::new(vec![Frame { w, h, px: vec![[0, 0, 0, 255]; w * h] }; n]));
    std::thread::scope(|s| for _ in 0..n.min(3) { s.spawn(|| loop {
        let Some(i) = next.lock().ok().and_then(|mut r| r.next()) else { break };
        if let Ok(f) = grab(path, at(i), w, h) { if let Ok(mut o) = out.lock() { o[i] = f; } }
    }); });
    out.into_inner().unwrap_or_default()
}
/// Good quality resize that does not bleed colour out of transparent areas.
pub(crate) fn resize(f: &Frame, w: usize, h: usize) -> Frame {
    if (f.w, f.h) == (w, h) { return f.clone(); }
    let clear = f.px.iter().any(|p| p[3] < 255);
    let mut px = f.px.clone();
    if clear { for p in &mut px { let a = p[3] as u32; for i in 0..3 { p[i] = ((p[i] as u32 * a + 127) / 255) as u8; } } }
    let Some(i) = image::RgbaImage::from_raw(f.w as u32, f.h as u32, px.into_flattened()) else { return f.clone() };
    let i = image::imageops::resize(&i, w as u32, h as u32, image::imageops::FilterType::CatmullRom);
    let mut px: Vec<[u8; 4]> = i.pixels().map(|p| p.0).collect();
    if clear { for p in &mut px { let a = p[3].max(1) as u32; for i in 0..3 { p[i] = (p[i] as u32 * 255 / a).min(255) as u8; } } }
    Frame { w, h, px }
}

type Timed = (f64, Arc<Frame>);
/// A running ffmpeg and the threads that empty its pipes. Dropping it ends all of them.
struct Run { child: Child, rx: Option<Receiver<Timed>>, threads: Vec<JoinHandle<()>> }
impl Drop for Run {
    fn drop(&mut self) {
        self.rx = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
        for t in self.threads.drain(..) { let _ = t.join(); }
    }
}
/// Decoded frames of one file at a fixed size.
pub struct Source {
    path: PathBuf, pub w: usize, pub h: usize, info: Info,
    run: Option<Run>,
    /// Where the running decoder started.
    from: f64,
    /// Recent frames in time order, so stepping back is instant.
    seen: VecDeque<Timed>,
    /// `seen` no longer starts where the decoder did.
    dropped: bool,
    next: Option<Timed>,
    eof: bool,
    /// Time of the last frame in the file, once known.
    last: Option<f64>,
    dead: bool,
}
const NEAR: f64 = 1.5;
const TINY: f64 = 1e-4;
impl Source {
    pub fn open(path: &Path, w: usize, h: usize) -> Result<Source, String> {
        let info = info(path)?;
        if info.media.w == 0 { return Err(format!("{} has no picture", info.media.name)); }
        Ok(Source { path: path.into(), w: w.max(1), h: h.max(1), info, run: None, from: 0., seen: VecDeque::new(), dropped: false, next: None, eof: false, last: None, dead: false })
    }
    pub fn alpha(&self) -> bool { self.info.alpha }

    fn seek(&mut self, from: f64) -> Result<(), String> {
        self.run = None; self.seen.clear(); self.next = None; self.eof = false; self.dropped = false;
        self.from = from;
        let (w, h, hdr, start, step) = (self.w, self.h, self.info.hdr, self.info.start, 1. / self.info.fps);
        // Raw video carries no times, so `showinfo` prints them. Original times (copyts) do not
        // depend on where the decoder started, which keeps preview and export on the same frame.
        let mut child = decode_cmd(&self.path, from, &self.info)
            .args(["-copyts", "-fps_mode", "passthrough", "-nostats", "-vf", &format!("{},showinfo=checksum=0", self.info.filter(w, h)), "-f", "rawvideo", "pipe:1"])
            .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(no_ffmpeg)?;
        let (Some(mut out), Some(err)) = (child.stdout.take(), child.stderr.take()) else { return Err("Could not read from ffmpeg".into()) };
        let (ttx, trx) = channel::<f64>();
        let (tx, rx) = sync_channel::<Timed>(3);
        let times = std::thread::spawn(move || {
            let (mut err, mut line, mut base) = (BufReader::new(err), vec![], 1.);
            while { line.clear(); err.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) } {
                let l = String::from_utf8_lossy(&line);
                if !l.contains("showinfo") { continue; }
                if let Some((a, b)) = after(&l, "config in time_base: ").and_then(|s| s.split(',').next()?.trim().split_once('/')) { base = a.parse().unwrap_or(1.) / b.parse().unwrap_or(1.); }
                else if l.contains(" n:") && let Some(p) = after(&l, " pts:") { let _ = ttx.send(p.split_whitespace().next().and_then(|p| p.parse::<f64>().ok()).map_or(f64::NAN, |p| p * base - start)); }
            }
        });
        let frames = std::thread::spawn(move || {
            let mut prev = from - step;
            loop {
                let mut px = vec![[0u8; 4]; w * h];
                if out.read_exact(px.as_flattened_mut()).is_err() { break; }
                let t = trx.recv_timeout(Duration::from_secs(5)).ok().filter(|t| t.is_finite()).unwrap_or(prev + step);
                prev = t;
                if hdr > 0 { tone_map(&mut px, hdr); }
                if tx.send((t, Arc::new(Frame { w, h, px }))).is_err() { break; }
            }
        });
        self.run = Some(Run { child, rx: Some(rx), threads: vec![times, frames] });
        Ok(())
    }
    /// The frame showing at `t`, if it has been read already.
    fn have(&self, t: f64) -> Option<Arc<Frame>> {
        let i = self.seen.iter().rposition(|f| f.0 <= t + TINY);
        match i {
            Some(i) if i + 1 < self.seen.len() || self.next.as_ref().map_or(self.eof, |n| n.0 > t + TINY) => Some(self.seen[i].1.clone()),
            None if self.from == 0. && !self.dropped => self.seen.front().or(self.next.as_ref()).map(|f| f.1.clone()), // the first frame can start late
            _ => None,
        }
    }
    /// True when reading on gets to `t` sooner than starting again would.
    fn ahead(&self, t: f64) -> bool { self.run.is_some() && !self.eof && t + TINY >= self.seen.back().map_or(self.from, |f| f.0) && t - self.seen.back().map_or(self.from, |f| f.0) < NEAR }
    fn read_to(&mut self, t: f64) {
        let keep = (48_000_000 / (self.w * self.h * 4)).clamp(2, 12);
        loop {
            if self.next.is_none() && !self.eof {
                let got = self.run.as_ref().and_then(|r| r.rx.as_ref()).map_or(Err(RecvTimeoutError::Disconnected), |r| r.recv_timeout(Duration::from_secs(30)));
                match got {
                    Ok(f) => self.next = Some(f),
                    Err(e) => { self.eof = true; if e == RecvTimeoutError::Disconnected { self.last = self.seen.back().map(|f| f.0).or(self.last); } }
                }
            }
            match self.next.take() {
                Some(f) if f.0 <= t + TINY => { self.seen.push_back(f); if self.seen.len() > keep { self.seen.pop_front(); self.dropped = true; } }
                n => { self.next = n; break; }
            }
        }
    }
    fn lead(&self, t: f64) -> f64 { // going back a little usually means more steps back follow
        let back = self.seen.front().is_some_and(|f| t < f.0 && t > f.0 - 1.);
        (1.5 / self.info.fps).max(if back { 0.3 } else { 0.1 })
    }
    /// The frame showing at `t` seconds. Past the end it is the last one. Waits for the decoder.
    pub fn get(&mut self, t: f64) -> Arc<Frame> {
        let t = self.last.map_or(t, |l| t.min(l)).max(0.);
        if self.dead { return Arc::new(Frame { w: 1, h: 1, px: vec![[0; 4]] }); }
        if let Some(f) = self.have(t) { return f; }
        if self.ahead(t) { self.read_to(t); if let Some(f) = self.have(t) { return f; } }
        let mut lead = self.lead(t);
        loop { // a frame can last long, or the picture can end before the sound: look further back until one is found
            let from = (t - lead).max(0.);
            if self.seek(from).is_err() { break; }
            self.read_to(t);
            if let Some(f) = self.have(t) { return f; }
            if from == 0. { break; }
            lead *= 10.;
        }
        self.dead = true;
        self.run = None;
        self.get(t)
    }
    /// Start decoding near `t` without waiting for it.
    pub fn prime(&mut self, t: f64) { if !self.dead && self.have(t).is_none() && !self.ahead(t) { let l = self.lead(t); let _ = self.seek((t - l).max(0.)); } }
}

// ---------------------------------------------------------------- sound

/// Decoded sound on disk: 48 kHz stereo i16, already at the clip's speed and equaliser setting.
pub struct Pcm { file: File, pub len: u64, /** undoes the headroom left for bass and treble */ gain: f32, /** samples to delay by, see open */ lag: i64, buf: Vec<u8> }

fn hash(s: &str) -> String { // FNV-1a twice; stable between runs, unlike the standard hasher
    let h = |seed: u64| s.bytes().fold(seed, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    format!("{:016x}{:016x}", h(0xcbf2_9ce4_8422_2325), h(0x8422_2325_cbf2_9ce4))
}
fn tidy(dir: &Path) {
    static ONCE: Once = Once::new();
    let dir = dir.to_path_buf();
    ONCE.call_once(|| tidy_now(&dir));
}
fn tidy_now(dir: &Path) {
    let old = |p: &Path, days: u64| stamp(p).and_then(|s| s.0.elapsed().ok()).is_some_and(|a| a > Duration::from_secs(days * 86400));
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let days = match p.extension().and_then(|e| e.to_str()) { Some("pcm") => 14, Some("part") => 1, _ => continue };
        if old(&p, days) { let _ = fs::remove_file(p); }
    }
}
/// Deletes its file unless told to keep it.
pub(crate) struct Temp(pub PathBuf);
impl Drop for Temp { fn drop(&mut self) { if !self.0.as_os_str().is_empty() { let _ = fs::remove_file(&self.0); } } }
impl Temp {
    pub fn keep_as(mut self, to: &Path) -> std::io::Result<()> { fs::rename(&self.0, to)?; self.0 = PathBuf::new(); Ok(()) }
}

impl Pcm {
    /// Decodes the first time, opens the cached copy after that.
    pub fn open(path: &Path, speed: f64, bass: f64, treble: f64) -> Result<Pcm, String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let st = stamp(path).ok_or_else(|| format!("Could not find {name}"))?;
        let dir = cache_dir().join("audio");
        fs::create_dir_all(&dir).map_err(|e| format!("Could not make the cache folder: {e}"))?;
        tidy(&dir);
        let when = st.0.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let file = dir.join(hash(&format!("2|{}|{when}|{}|{speed:.4}|{bass:.1}|{treble:.1}", path.display(), st.1)) + ".pcm");
        let head = bass.max(treble).max(0.);
        if !file.exists() {
            let mono = info(path)?.mono;
            let tmp = Temp(dir.join(format!("{}-{}.part", std::process::id(), crate::model::uid())));
            let mut f = format!("aresample={RATE}:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts={}", if mono { "mono,pan=stereo|c0=c0|c1=c0" } else { "stereo" }); // plain mono to stereo loses 3 dB
            if head > 0. { f += &format!(",volume=-{head:.2}dB"); }
            if bass != 0. { f += &format!(",bass=g={bass:.2}:f=160:t=s:w=1"); }
            if treble != 0. { f += &format!(",treble=g={treble:.2}:f=4000:t=s:w=1"); }
            let mut s = speed; // one step may at most halve or double, or it starts to skip
            while s > 2.0001 { f += ",atempo=2"; s /= 2.; }
            while s < 0.4999 { f += ",atempo=0.5"; s /= 0.5; }
            if (s - 1.).abs() > 1e-6 { f += &format!(",atempo={s:.6}"); }
            let out = cmd().args(["-v", "error"]).arg("-i").arg(url(path)).args(["-map", "0:a:0", "-vn", "-af", &f, "-ac", "2", "-ar", "48000", "-f", "s16le", "-y"]).arg(url(&tmp.0)).output().map_err(no_ffmpeg)?;
            if !out.status.success() { return Err(format!("Could not read the sound of {name}: {}", short(&out.stderr))); }
            tmp.keep_as(&file).map_err(|e| format!("Could not save decoded sound: {e}"))?;
        }
        let f = File::options().read(true).write(true).open(&file).map_err(|e| format!("Could not open decoded sound: {e}"))?;
        let _ = f.set_modified(SystemTime::now()); // marks it as used, see tidy
        // atempo spreads sound to both sides, a bit more to the front. Measured with beeps.
        let lag = if speed < 1. { 0.02 * (1. / speed - 1.) } else { 0.004 * (speed - 1.) };
        let len = f.metadata().map_or(0, |m| m.len() / 4);
        Ok(Pcm { file: f, len, gain: 10f64.powf(head / 20.) as f32 / 32768., lag: (lag * RATE as f64) as i64, buf: vec![] })
    }
    /// Samples from position `at`, silence outside the file.
    pub fn read(&mut self, at: i64, out: &mut [[f32; 2]]) {
        out.fill([0.; 2]);
        let at = at - self.lag;
        let (a, b) = (at.max(0), (at + out.len() as i64).min(self.len as i64));
        if b <= a { return; }
        self.buf.resize((b - a) as usize * 4, 0);
        if self.file.seek(SeekFrom::Start(a as u64 * 4)).is_err() || self.file.read_exact(&mut self.buf).is_err() { return; }
        for (o, s) in out[(a - at) as usize..].iter_mut().zip(self.buf.as_chunks::<4>().0) { *o = [i16::from_le_bytes([s[0], s[1]]) as f32 * self.gain, i16::from_le_bytes([s[2], s[3]]) as f32 * self.gain]; }
    }
}
/// The part of ffmpeg's complaint worth showing.
pub(crate) fn short(err: &[u8]) -> String {
    let s = String::from_utf8_lossy(err);
    let l = s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("Conversion failed")).map(|l| if l.starts_with('[') { l.split_once("] ").map_or(l, |x| x.1) } else { l }).next_back().unwrap_or("unknown error");
    l.chars().take(200).collect()
}
/// Loudest sample in each 1/`per_sec` of a second, 0..=1.
pub fn peaks(pcm: &Pcm, per_sec: u32) -> Vec<f32> {
    let step = (RATE / per_sec.clamp(1, RATE)) as u64;
    let Ok(mut f) = pcm.file.try_clone() else { return vec![] };
    if f.seek(SeekFrom::Start(0)).is_err() { return vec![]; }
    let (mut out, mut r, mut buf) = (Vec::with_capacity((pcm.len / step) as usize + 1), BufReader::with_capacity(1 << 18, f), vec![0u8; step as usize * 4]);
    for i in 0..pcm.len.div_ceil(step) {
        let n = (pcm.len - i * step).min(step) as usize * 4;
        if r.read_exact(&mut buf[..n]).is_err() { break; }
        let m = buf[..n].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b).unsigned_abs()).max().unwrap_or(0);
        out.push((m as f32 * pcm.gain).min(1.));
    }
    out
}

type SoundKey = (String, u64, u64, u64);
/// Mixes every audible clip. Decoded sound stays on disk.
#[derive(Default)]
pub struct Mixer { pcm: HashMap<SoundKey, Pcm>, tmp: Vec<[f32; 2]> }
const GRID: u64 = 64;
impl Mixer {
    pub fn new() -> Self { Self::default() }
    fn key(p: &Project, c: &Clip) -> Option<SoundKey> { Some((p.media_of(c)?.path.clone(), c.speed.to_bits(), c.val("bass", 0.).to_bits(), c.val("treble", 0.).to_bits())) }
    /// Decode what is missing. Can take a while. Missing files stay silent; other files are still
    /// decoded when one fails.
    pub fn prepare(&mut self, p: &Project) -> Result<(), String> {
        let (mut used, mut bad) = (std::collections::HashSet::new(), None);
        for c in p.clips.iter().filter(|c| p.audible(c)) {
            let Some(k) = Self::key(p, c) else { continue };
            if !used.insert(k.clone()) || self.pcm.contains_key(&k) || !Path::new(&k.0).exists() { continue; }
            match Pcm::open(Path::new(&k.0), c.speed, c.val("bass", 0.), c.val("treble", 0.)) { Ok(s) => { self.pcm.insert(k, s); } Err(e) => { bad.get_or_insert(e); } }
        }
        self.pcm.retain(|k, _| used.contains(k));
        bad.map_or(Ok(()), Err)
    }
    pub fn mix(&mut self, p: &Project, from: u64, out: &mut [[f32; 2]]) {
        out.fill([0.; 2]);
        let (sr, n) = (RATE as f64, out.len() as u64);
        if n == 0 { return; }
        // Volume is worked out on a fixed grid and joined with straight lines, so the result does
        // not depend on block size and cuts do not click.
        let (g0, g1) = (from / GRID, (from + n).div_ceil(GRID));
        for c in &p.clips {
            let slack = 0.01 + c.tr.as_ref().map_or(0., |t| t.dur);
            if (from + n) as f64 / sr < c.start - slack || !p.audible(c) { continue; }
            let tail = p.next_of(c).and_then(|x| x.tr.as_ref()).map_or(0., |t| t.dur);
            if from as f64 / sr > c.end() + tail + 0.01 { continue; }
            let Some(s) = Self::key(p, c).and_then(|k| self.pcm.get_mut(&k)) else { continue };
            let gains: Vec<f32> = (g0..=g1).map(|g| p.gain_at(c, (g * GRID) as f64 / sr) as f32).collect();
            if gains.iter().all(|g| *g == 0.) { continue; }
            self.tmp.resize(out.len(), [0.; 2]);
            s.read(from as i64 + ((c.src / c.speed - c.start) * sr).round() as i64, &mut self.tmp);
            for (i, (o, s)) in out.iter_mut().zip(&self.tmp).enumerate() {
                let at = from + i as u64;
                let (j, f) = ((at / GRID - g0) as usize, (at % GRID) as f32 / GRID as f32);
                let g = gains[j] * (1. - f) + gains[j + 1] * f;
                o[0] += s[0] * g; o[1] += s[1] * g;
            }
        }
        for v in out.as_flattened_mut() { let a = v.abs(); if a > 0.8 { *v = v.signum() * (0.8 + 0.2 * ((a - 0.8) / 0.2).tanh()); } }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    /// A folder for generated files. Also points the cache there.
    pub fn dir() -> PathBuf {
        static D: LazyLock<PathBuf> = LazyLock::new(|| {
            let d = std::env::temp_dir().join(format!("coffee-test-{}", std::process::id()));
            fs::create_dir_all(&d).unwrap();
            unsafe { std::env::set_var("COFFEE_CACHE", d.join("cache")) };
            d
        });
        D.clone()
    }
    pub fn make(name: &str, args: &str) -> PathBuf {
        static L: Mutex<()> = Mutex::new(());
        let _g = L.lock().unwrap_or_else(|e| e.into_inner());
        let p = dir().join(name);
        if !p.exists() {
            let o = Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args.split_whitespace()).arg(&p).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        }
        p
    }
    /// 8 grey blocks spell the frame number in binary, black or white each.
    pub fn counted(name: &str, fps: &str, secs: u32, extra: &str) -> PathBuf {
        make(name, &format!("-f lavfi -i color=black:s=320x180:r={fps}:d={secs},format=gray,geq=lum='255*mod(floor(N/pow(2,floor(X/40))),2)' {extra} -pix_fmt yuv420p"))
    }
    pub fn number(f: &Frame) -> usize { (0..8).filter(|b| f.px[f.h / 2 * f.w + (2 * b + 1) * f.w / 16][0] > 128).map(|b| 1 << b).sum() }
    /// White flash and a beep, both from 2.0 to 2.2 seconds.
    pub fn flash() -> PathBuf {
        make("flash.mp4", "-f lavfi -i color=black:s=320x180:r=30:d=6,format=gray,geq=lum='255*between(N,60,65)' -f lavfi -i aevalsrc=exprs='0.5*sin(2*PI*1000*t)*between(t,2,2.2)':s=44100:d=6 -pix_fmt yuv420p -g 45 -c:a aac")
    }

    #[test]
    fn reads_ffmpeg_output() {
        let i = parse("Input #0, mov,mp4, from 'x, y.mov':\n  Duration: 00:01:02.50, start: 0.100000, bitrate: 1 kb/s\n  Stream #0:0[0x1](und): Video: hevc (Main 10) (hvc1 / 0x31637668), yuv420p10le(tv, bt2020nc/bt2020/arib-std-b67), 1920x1080, 9 kb/s, 29.97 fps, 30 tbr (default)\n    Side data:\n      displaymatrix: rotation of -90.00 degrees\n  Stream #0:1(und): Audio: aac (LC), 44100 Hz\n");
        assert_eq!((i.media.w, i.media.h, i.media.dur, i.media.has_audio, i.media.kind.as_str()), (1080, 1920, 62.5, true, "video"));
        assert_eq!((i.hdr, i.matrix, i.start, i.fps), (1, "bt2020", 0.1, 29.97));
        let i = parse("Input #0, mp3, from 'a.mp3':\n  Duration: 00:00:03.00, start: 0.02\n  Stream #0:0: Audio: mp3\n  Stream #0:1: Video: mjpeg (Baseline), yuvj420p(pc), 500x500 [SAR 1:1 DAR 1:1], 90k tbr (attached pic)\n");
        assert_eq!((i.media.kind.as_str(), i.media.w), ("audio", 0));
        let i = parse("  Stream #0:0: Video: mpeg2video, yuv420p(tv), 720x576 [SAR 16:15 DAR 4:3], 25 fps\n");
        assert_eq!((i.media.w, i.media.h, i.matrix), (768, 576, "bt601"));
    }
    #[test]
    fn right_frame_from_anywhere() {
        for (name, fps, rate, extra) in [("n30.mp4", "30", 30., "-g 60"), ("n24.mkv", "24", 24., "-g 100"), ("n25.ts", "25", 25., "-g 50"), ("n2997.mp4", "30000/1001", 30000. / 1001., ""), ("n30.avi", "30", 30., "-c:v mpeg4 -q:v 2")] {
            let p = counted(name, fps, 7, extra);
            let mut s = Source::open(&p, 160, 90).unwrap();
            let end = (7. * rate as f64).round() as usize - 1;
            for i in [0usize, 1, 2, 3, 40, 41, 39, 38, 37, 36, 5, 150, 100, 101, 130, end, end - 1, 0] {
                assert_eq!(number(&s.get((i as f64 + 0.3) / rate)), i, "{name}");
            }
            assert_eq!(number(&s.get(50.)), end, "{name} holds its last frame");
            assert_eq!(number(&Source::open(&p, 160, 90).unwrap().get(50.)), end, "{name} opened past the end");
        }
    }
    #[test]
    fn hdr_white_stays_white() {
        let mut p = [[0, 0, 0, 255], [191, 191, 191, 255], [255, 255, 255, 255]];
        tone_map(&mut p, 1);
        println!("HLG {p:?}");
        assert!(p[0][0] < 3 && (215..245).contains(&p[1][0]) && p[1][0].abs_diff(p[1][2]) < 3 && p[2][0] > 250);
        let mut p = [[0, 0, 0, 255], [148, 148, 148, 255]]; // 203 nits
        tone_map(&mut p, 2);
        println!("PQ {p:?}");
        assert!(p[0][0] < 3 && (215..245).contains(&p[1][0]));
    }
    #[test]
    fn slow_slideshow_frames_are_found() {
        let p = make("slow.mkv", "-f lavfi -i color=black:s=320x180:r=1/3:d=30,format=gray,geq=lum='255*mod(floor(N/pow(2,floor(X/40))),2)' -pix_fmt yuv420p");
        let mut s = Source::open(&p, 160, 90).unwrap();
        for i in [7usize, 2, 9, 0] { assert_eq!(number(&s.get(i as f64 * 3. + 2.7)), i); }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn dropping_a_source_ends_ffmpeg() {
        let p = counted("n30.mp4", "30", 7, "-g 60");
        let mut s = Source::open(&p, 1920, 1080).unwrap();
        s.get(1.);
        let id = s.run.as_ref().unwrap().child.id();
        assert!(Path::new(&format!("/proc/{id}")).exists());
        drop(s);
        assert!(!Path::new(&format!("/proc/{id}")).exists());
        let mut s = Source::open(&p, 1920, 1080).unwrap();
        s.prime(3.); // never read
        let id = s.run.as_ref().unwrap().child.id();
        drop(s);
        assert!(!Path::new(&format!("/proc/{id}")).exists());
    }
    #[test]
    fn phone_video_rotation_and_bad_files() {
        let p = counted("n30.mp4", "30", 7, "-g 60");
        let r = make("rot.mp4", &format!("-display_rotation 90 -i {} -c copy", p.display()));
        let m = probe(&r).unwrap();
        assert_eq!((m.w, m.h), (180, 320));
        assert_eq!(Source::open(&r, 90, 160).unwrap().get(1.).px.len(), 90 * 160);
        let bad = dir().join("bad.mp4");
        fs::write(&bad, b"hello").unwrap();
        assert!(probe(&bad).is_err() && probe(Path::new("/nope.mp4")).is_err());
        assert_eq!(thumbs(&p, 7., 4, 45).len(), 4);
        let t = thumbs(&p, 7., 10, 90);
        assert_eq!((t.len(), number(&t[2]), t[0].w), (10, 52, 160));
    }
    /// First and last moment louder than `lim`, in seconds.
    pub fn loud(s: &[[f32; 2]], lim: f32) -> (f64, f64) { (s.iter().position(|v| v[0].abs() > lim).unwrap() as f64 / 48e3, s.iter().rposition(|v| v[0].abs() > lim).unwrap() as f64 / 48e3) }
    #[test]
    fn sound_lands_on_time_at_any_speed() {
        let p = flash();
        let mut m = probe(&p).unwrap(); m.id = "m".into();
        for (speed, src) in [(1., 0.), (1., 1.25), (2., 0.5), (0.5, 1.5), (5., 0.), (0.25, 1.8)] {
            let mut pr = Project { media: vec![m.clone()], ..Default::default() };
            pr.clips.push(Clip { track: "v1".into(), media: Some("m".into()), start: 0.5, src, speed, dur: (6. - src) / speed, ..Default::default() });
            let mut x = Mixer::new();
            x.prepare(&pr).unwrap();
            let mut out = vec![[0.; 2]; (pr.duration() * 48e3) as usize];
            for (i, b) in out.chunks_mut(777).enumerate() { x.mix(&pr, i as u64 * 777, b); } // odd blocks must join up
            let (a, z) = loud(&out, 0.1);
            let (wa, wz) = (0.5 + (2. - src) / speed, 0.5 + (2.2 - src) / speed);
            println!("speed {speed} src {src}: {a:.4} (want {wa:.4}) .. {z:.4} (want {wz:.4})");
            assert!((a - wa).abs().max((z - wz).abs()) < if speed == 1. { 0.002 } else if speed < 0.5 { 0.045 } else { 0.025 }, "speed {speed}");
            let mut one = vec![[0.; 2]; out.len()];
            x.mix(&pr, 0, &mut one);
            assert!(one == out);
        }
    }
    #[test]
    fn peaks_equaliser_and_cache() {
        let p = flash();
        let s = Pcm::open(&p, 1., 0., 0.).unwrap();
        let k = peaks(&s, 100);
        assert!((k.len() as i32 - 600).abs() < 12 && k[210] > 0.4 && k[100] < 0.02);
        let low = make("low.wav", "-f lavfi -i aevalsrc=exprs='0.5*sin(2*PI*60*t)':s=48000:d=2");
        let at = |b, t| peaks(&Pcm::open(&low, 1., b, t).unwrap(), 10)[10];
        println!("60 Hz: flat {} bass- {} bass+ {} treble- {}", at(0., 0.), at(-24., 0.), at(4., 0.), at(0., -24.));
        assert!(at(-24., 0.) < 0.12 && at(4., 0.) > 0.65 && (at(0., -24.) - 0.5).abs() < 0.03);
        let d = dir().join("tidy"); fs::create_dir_all(&d).unwrap();
        for (n, days) in [("a.pcm", 20u64), ("b.pcm", 3), ("c.txt", 90)] { fs::write(d.join(n), b"x").unwrap(); File::options().write(true).open(d.join(n)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(days * 86400)).unwrap(); }
        tidy_now(&d);
        assert!(!d.join("a.pcm").exists() && d.join("b.pcm").exists() && d.join("c.txt").exists());
    }
}
