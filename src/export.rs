//! Writes a project to a video file: frames from `Compositor`, sound from `Mixer`, ffmpeg encodes.
use crate::compose::Compositor;
use crate::media::{Mixer, RATE, Temp, cache_dir, cmd, no_ffmpeg, short, url};
use crate::model::Project;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Debug)]
pub struct Opts { pub path: PathBuf, pub w: usize, pub h: usize, pub fps: f64, /** 0..=100 */ pub quality: u8, pub hevc: bool }

pub const CANCELLED: &str = "Cancelled";

struct Kid(Child);
impl Drop for Kid { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

/// Frame rate as the exact fraction video uses, so 29.97 means 30000/1001.
fn ratio(fps: f64) -> (u32, u32) {
    let near = (fps * 1.001).round();
    if (fps - fps.round()).abs() > 1e-6 && (near / 1.001 - fps).abs() < 0.006 { (near as u32 * 1000, 1001) } else { ((fps * 1000.).round() as u32, 1000) }
}
fn bitrate(o: &Opts) -> u64 {
    let q = o.quality.min(100) as f64 / 100.;
    let k = 0.04 * 8f64.powf(q) * if o.fps > 40. { 0.75 } else { 1. } * if o.hevc { 0.65 } else { 1. };
    ((o.w * o.h) as f64 * o.fps * k) as u64
}
fn encoder_args(name: &str, o: &Opts) -> Vec<String> {
    let mut a = vec!["-c:v".to_string(), name.into()];
    let q = o.quality.min(100) as f64;
    match name {
        "libx264" => a.extend(["-preset", "veryfast", "-profile:v", "high", "-crf", &format!("{:.1}", 32. - q * 0.17)].map(String::from)),
        "libx265" => a.extend(["-preset", "fast", "-x265-params", "log-level=error", "-crf", &format!("{:.1}", 35. - q * 0.18)].map(String::from)),
        _ => a.extend(["-b:v".into(), bitrate(o).to_string()]),
    }
    if name.ends_with("videotoolbox") { a.extend(["-allow_sw", "1"].map(String::from)); }
    if o.hevc { a.extend(["-tag:v", "hvc1"].map(String::from)); }
    a.extend(["-g".into(), ((o.fps * 2.).round() as u32).max(1).to_string()]);
    a
}
/// First encoder that really works on this computer at this size.
fn encoder(o: &Opts) -> Result<&'static str, String> {
    static KNOWN: LazyLock<Mutex<HashMap<(bool, usize, usize), &'static str>>> = LazyLock::new(Default::default);
    let key = (o.hevc, o.w, o.h);
    if let Some(e) = KNOWN.lock().ok().and_then(|k| k.get(&key).copied()) { return Ok(e); }
    let mut list: Vec<&'static str> = if o.hevc { vec!["libx265", "hevc_nvenc", "hevc_qsv", "hevc_amf", "hevc_mf"] } else { vec!["libx264", "h264_nvenc", "h264_qsv", "h264_amf", "h264_mf", "libopenh264"] };
    if cfg!(target_os = "macos") { list.insert(0, if o.hevc { "hevc_videotoolbox" } else { "h264_videotoolbox" }); }
    let mut why = String::new();
    for name in list {
        let mut kid = video_in(cmd(), o).args(["-pix_fmt", "yuv420p"]).args(encoder_args(name, o)).args(["-f", "null", "-"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(no_ffmpeg)?;
        if let Some(mut i) = kid.stdin.take() { let row = vec![0; o.w * 4]; for _ in 0..o.h * 2 { if i.write_all(&row).is_err() { break; } } }
        let out = kid.wait_with_output().map_err(no_ffmpeg)?;
        if out.status.success() { if let Ok(mut k) = KNOWN.lock() { k.insert(key, name); } return Ok(name); }
        if !String::from_utf8_lossy(&out.stderr).contains("Unknown encoder") { why = short(&out.stderr); }
    }
    Err(format!("This computer can't write {} at {} x {}. Try a smaller size{}", if o.hevc { "HEVC" } else { "H.264" }, o.w, o.h, if why.is_empty() { ".".into() } else { format!(": {why}") }))
}
fn video_in(mut c: Command, o: &Opts) -> Command {
    let (n, d) = ratio(o.fps);
    c.args(["-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{}x{}", o.w, o.h), "-framerate", &format!("{n}/{d}"), "-i", "pipe:0"]);
    c
}
fn same_file(a: &Path, b: &Path) -> bool { matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b) }

/// Export the whole project. `progress` gets 0..=1. Nothing is left behind on failure or cancel.
pub fn run(p: &Project, opts: &Opts, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<(), String> {
    let mut o = opts.clone();
    (o.w, o.h) = (o.w.clamp(16, 8192) & !1, o.h.clamp(16, 8192) & !1); // H.264 needs even sizes
    if !o.fps.is_finite() || !(1. ..=240.).contains(&o.fps) { return Err("Pick a frame rate between 1 and 240".into()); }
    let (n, d) = ratio(o.fps);
    o.fps = n as f64 / d as f64;
    let len = p.duration();
    if len <= 0. { return Err("There is nothing on the timeline to export".into()); }
    if p.media.iter().any(|m| same_file(Path::new(&m.path), &o.path)) { return Err("That file is used in this project. Pick another name.".into()); }
    let stop = || if cancel.load(Ordering::Relaxed) { Err(CANCELLED.to_string()) } else { Ok(()) };
    let frames = ((len * o.fps - 1e-3).ceil() as usize).max(1);
    // the same project at the export's frame rate, so 60 fps footage in a 30 fps project keeps every frame
    let p = Project { fps: o.fps, ..p.clone() };
    progress(0.);
    let enc = encoder(&o)?;
    stop()?;

    let mut sound = None;
    if p.clips.iter().any(|c| p.audible(c)) {
        let mut m = Mixer::new();
        m.prepare(&p)?;
        let dir = cache_dir().join("audio");
        fs::create_dir_all(&dir).map_err(|e| format!("Could not make the cache folder: {e}"))?;
        let tmp = Temp(dir.join(format!("mix-{}-{}.part", std::process::id(), crate::model::uid())));
        let fail = |e: std::io::Error| format!("Could not save the sound: {e}");
        let mut f = BufWriter::new(File::create(&tmp.0).map_err(fail)?);
        let total = (frames as f64 / o.fps * RATE as f64).round() as u64;
        let (mut at, mut buf) = (0, vec![[0f32; 2]; 1 << 14]);
        while at < total {
            stop()?;
            let b = &mut buf[..(total - at).min(1 << 14) as usize];
            m.mix(&p, at, b);
            for v in b.as_flattened() { f.write_all(&((v * 32767.) as i16).to_le_bytes()).map_err(fail)?; }
            at += b.len() as u64;
        }
        f.into_inner().map_err(|e| fail(e.into_error()))?;
        sound = Some(tmp);
    }

    let name = o.path.file_name().ok_or("Pick a file name")?.to_string_lossy().into_owned();
    let tmp = Temp(o.path.with_file_name(format!(".{name}.{}.part", crate::model::uid())));
    let mut c = video_in(cmd(), &o);
    if let Some(s) = &sound { c.args(["-f", "s16le", "-ar", "48000", "-ac", "2", "-i"]).arg(url(&s.0)).args(["-map", "0:v", "-map", "1:a", "-c:a", "aac", "-b:a", "192k"]); }
    c.args(["-vf", "scale=flags=bicubic+accurate_rnd+full_chroma_inp:in_range=pc:out_range=tv:out_color_matrix=bt709,format=yuv420p"]).args(encoder_args(enc, &o));
    c.args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv", "-movflags", "+faststart"]);
    let mov = o.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mov"));
    c.args(["-f", if mov { "mov" } else { "mp4" }, "-y"]).arg(url(&tmp.0));
    let mut kid = Kid(c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(no_ffmpeg)?);
    let (Some(mut to), Some(mut err)) = (kid.0.stdin.take(), kid.0.stderr.take()) else { return Err("Could not talk to ffmpeg".into()) };
    let log = std::thread::spawn(move || { let mut s = vec![]; let _ = err.read_to_end(&mut s); s });
    // drawing and encoding overlap; two finished frames may wait in between
    let (tx, rx) = sync_channel::<crate::media::Frame>(2);
    let feed = std::thread::spawn(move || rx.into_iter().all(|f| to.write_all(f.px.as_flattened()).is_ok()));
    let mut comp = Compositor::new();
    let mut fine = true;
    for i in 0..frames {
        if let Err(e) = stop() {
            let _ = kid.0.kill(); // unblocks the writer
            drop(tx); let _ = feed.join(); let _ = log.join();
            return Err(e);
        }
        if tx.send(comp.frame(&p, i as f64 / o.fps, o.w, o.h)).is_err() { fine = false; break; }
        progress((i + 1) as f32 / frames as f32 * 0.99);
    }
    drop(tx);
    fine &= feed.join().unwrap_or(false);
    // the encoder may still be busy; keep listening for cancel
    let status = loop {
        match kid.0.try_wait().map_err(|e| e.to_string())? { Some(s) => break s, None => { stop()?; std::thread::sleep(std::time::Duration::from_millis(15)); } }
    };
    let log = log.join().unwrap_or_default();
    if !fine || !status.success() { return Err(format!("Could not write the video: {}", short(&log))); }
    stop()?;
    tmp.keep_as(&o.path).map_err(|e| format!("Could not save {name}: {e}"))?;
    progress(1.);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::tests::{add, project, words};
    use crate::media::tests::{counted, dir, flash, loud, make, number};
    use crate::media::{Pcm, Source, probe};
    use std::time::Instant;

    fn opts(name: &str, w: usize, h: usize) -> Opts { Opts { path: dir().join(name), w, h, fps: 30., quality: 80, hevc: false } }
    fn go(p: &Project, o: &Opts) { run(p, o, &|_| (), &AtomicBool::new(false)).unwrap() }

    #[test]
    fn colours_survive_a_round_trip() {
        // source size and tags, then the export size: HD and SD use different colour matrices
        for (name, size, m) in [("hd709.mp4", "1920x1080", "bt709"), ("sd601.mp4", "640x360", "smpte170m"), ("sdnone.mp4", "640x360", ""), ("full.mp4", "1280x720", "bt709 pc")] {
            for (n, rgb) in [[200u8, 40, 60], [30, 180, 90], [128, 128, 128], [20, 60, 210]].iter().enumerate() {
                let (mat, range) = (if m.is_empty() { "smpte170m" } else { m.split(' ').next().unwrap() }, if m.ends_with("pc") { "pc" } else { "tv" });
                let tag = if m.is_empty() { String::new() } else { format!("-colorspace {mat} -color_primaries bt709 -color_trc bt709 -color_range {range}") };
                let src = make(&format!("{n}{name}"), &format!("-f lavfi -i color=0x{:02x}{:02x}{:02x}:s={size}:r=30:d=0.4,format=gbrp -vf scale=out_color_matrix={mat}:out_range={range}:flags=accurate_rnd,format=yuv420p {tag} -crf 5", rgb[0], rgb[1], rgb[2]));
                let mut p = project(&[&src]);
                add(&mut p, "v1", 0, 0., 0.3);
                for (w, h) in [(1280, 720), (640, 360)] {
                    let o = opts(&format!("out-{n}-{w}-{name}"), w, h);
                    go(&p, &o);
                    // read it back with the matrix the file claims, not with our own reader
                    let out = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&o.path).args(["-frames:v", "1", "-vf", "scale=in_color_matrix=auto:flags=accurate_rnd+full_chroma_int,format=rgb24", "-f", "rawvideo", "-"]).output().unwrap().stdout;
                    let got = &out[(h / 2 * w + w / 2) * 3..][..3];
                    println!("{name} {w}: {rgb:?} -> {got:?}");
                    assert!((0..3).all(|i| (got[i] as i32 - rgb[i] as i32).abs() <= 3), "{name} {w}: {rgb:?} became {got:?}");
                    let i = Command::new("ffmpeg").arg("-i").arg(&o.path).output().unwrap().stderr;
                    assert!(String::from_utf8_lossy(&i).contains("yuv420p(tv, bt709"));
                }
            }
        }
    }
    #[test]
    fn export_has_every_frame_and_matches_preview() {
        let v = counted("n30.mp4", "30", 7, "-g 60");
        let mut p = project(&[&v]);
        let i = add(&mut p, "v1", 0, 0., 2.); p.clips[i].src = 1.;
        let i = add(&mut p, "v1", 0, 2., 1.); p.clips[i].speed = 3.; p.clips[i].src = 0.5;
        let o = opts("count.mp4", 640, 360);
        go(&p, &o);
        let m = probe(&o.path).unwrap();
        assert!((m.dur - 3.).abs() < 0.03, "{}", m.dur);
        let (mut s, mut c) = (Source::open(&o.path, 320, 180).unwrap(), Compositor::new());
        for i in 0..90 {
            let want = if i < 60 { 30 + i } else { 15 + (i - 60) * 3 };
            assert_eq!(number(&s.get((i as f64 + 0.3) / 30.)), want, "exported frame {i}");
            assert_eq!(number(&c.frame(&p, i as f64 / 30., 320, 180)), want, "previewed frame {i}");
        }
    }
    #[test]
    fn hevc_and_quality() {
        let v = counted("n30.mp4", "30", 7, "-g 60");
        let mut p = project(&[&v]);
        add(&mut p, "v1", 0, 0., 1.);
        let o = Opts { hevc: true, ..opts("h.mov", 320, 180) };
        go(&p, &o);
        assert_eq!(number(&Source::open(&o.path, 320, 180).unwrap().get(0.71)), 21);
        assert!(encoder_args("libx264", &Opts { quality: 100, ..o.clone() }).contains(&"15.0".to_string()) && bitrate(&Opts { quality: 90, ..o.clone() }) > bitrate(&Opts { quality: 10, ..o }));
    }
    #[test]
    fn sound_and_picture_stay_together() {
        let f = flash(); // both at 2.0 to 2.2 s
        for (speed, src, start) in [(1., 0., 0.), (1., 1.3, 0.7), (2., 0.4, 0.5), (0.5, 1.6, 0.)] {
            let mut p = project(&[&f]);
            let i = add(&mut p, "v1", 0, start, (4. - src) / speed);
            p.clips[i].src = src; p.clips[i].speed = speed;
            let o = opts(&format!("sync{speed}{src}.mp4"), 320, 180);
            go(&p, &o);
            let n = (p.duration() * 30.).round() as usize;
            let mut s = Source::open(&o.path, 32, 18).unwrap();
            let lit = (0..n).position(|i| s.get((i as f64 + 0.3) / 30.).px[300][0] > 128).unwrap() as f64 / 30.;
            let mut pcm = Pcm::open(&o.path, 1., 0., 0.).unwrap();
            let mut all = vec![[0.; 2]; pcm.len as usize];
            pcm.read(0, &mut all);
            let heard = loud(&all, 0.1).0;
            let want = start + (2. - src) / speed;
            println!("speed {speed} from {src}: want {want:.3}, flash {lit:.3}, beep {heard:.3}");
            assert!((lit - want).abs() < 0.034 && (heard - want).abs() < 0.03);
        }
    }
    #[test]
    fn failures_leave_nothing_behind() {
        let v = counted("n30.mp4", "30", 7, "-g 60");
        let mut p = project(&[&v]);
        let i = add(&mut p, "v1", 0, 0., 6.);
        let stop = AtomicBool::new(false);
        let o = opts("cancelled.mp4", 1280, 720);
        let e = run(&p, &o, &|f| if f > 0.2 { stop.store(true, Ordering::Relaxed) }, &stop);
        assert!(e == Err(CANCELLED.into()) && !o.path.exists());
        assert!(!fs::read_dir(dir()).unwrap().flatten().any(|f| f.file_name().to_string_lossy().starts_with(".cancelled")));
        let e = run(&p, &Opts { path: "/nowhere/x.mp4".into(), ..o.clone() }, &|_| (), &AtomicBool::new(false)).unwrap_err();
        println!("{e}");
        assert!(e.contains("No such file"));
        assert!(run(&p, &Opts { path: v.clone(), ..o.clone() }, &|_| (), &AtomicBool::new(false)).is_err() && v.exists());
        p.clips.remove(i);
        assert!(run(&p, &o, &|_| (), &AtomicBool::new(false)).is_err());
        assert_eq!(ratio(29.97), (30000, 1001)); assert_eq!(ratio(23.976), (24000, 1001)); assert_eq!(ratio(25.), (25000, 1000));
    }
    #[test]
    #[ignore]
    fn speed() {
        let v = make("hd.mp4", "-f lavfi -i testsrc2=s=1920x1080:r=30:d=12 -vf noise=alls=3:allf=t -c:v libx264 -preset fast -crf 23 -pix_fmt yuv420p");
        let mut p = project(&[&v]);
        let i = add(&mut p, "v1", 0, 0., 5.);
        let o = Opts { quality: 70, ..opts("speed.mp4", 1920, 1080) };
        for name in ["plain", "graded + text"] {
            let s = Instant::now();
            go(&p, &o);
            println!("1080p export, {name}: {:.0} fps, {} kB", 150. / s.elapsed().as_secs_f64(), fs::metadata(&o.path).unwrap().len() / 1000);
            p.clips[i].look = "blockm".into(); let t = words(&mut p, "Сайн уу Монгол"); p.clips[t].dur = 5.;
        }
    }
}
