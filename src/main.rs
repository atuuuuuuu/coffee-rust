#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use coffee::{export, media, model::*, ui};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let r = match a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--version"] => { println!("Coffee {}", env!("CARGO_PKG_VERSION")); Ok(()) }
        ["--export", project, out] => std::fs::read_to_string(project).map_err(|e| e.to_string()).and_then(|s| Project::from_json(&s)).and_then(|p| render(&p, out)),
        ["--selftest", clip, out] => selftest(Path::new(clip), out),
        _ => window(a.iter().filter(|s| !s.starts_with('-')).map(PathBuf::from).filter(|p| p.exists()).collect()),
    };
    if let Err(e) = r { eprintln!("Coffee: {e}"); std::process::exit(1); }
}
fn render(p: &Project, out: &str) -> Result<(), String> {
    let o = export::Opts { path: out.into(), w: p.w as usize, h: p.h as usize, fps: p.fps, quality: 75, hevc: false };
    export::run(p, &o, &|_| {}, &AtomicBool::new(false))
}
/// Import, cut, speed up, title, grade, crossfade and export. Used to check packaged builds.
fn selftest(clip: &Path, out: &str) -> Result<(), String> {
    let m = media::probe(clip)?;
    let mut p = Project { w: 640, h: 360, ..Default::default() };
    p.clips.push(Clip { id: "a".into(), track: "v1".into(), media: Some(m.id.clone()), dur: p.q(m.dur), look: "gobi".into(), ..Default::default() });
    p.media.push(m);
    let b = p.split("a", 1.5).ok_or("split failed")?;
    p.set_speed(&b, 1.5);
    if let Some(c) = p.clip_mut(&b) { c.tr = Some(Trans { kind: "dissolve".into(), dur: 0.5, align: "center".into() }); }
    p.clips.push(Clip { kind: Kind::Text, track: "t1".into(), dur: 2.0, text: Some(Text { s: "Өглөөний мэнд".into(), anim: "up".into(), ..Default::default() }), ..Default::default() });
    render(&p, out)
}
fn window(files: Vec<PathBuf>) -> Result<(), String> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default();
    let o = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_title("Coffee").with_app_id("io.github.atuuuuuuu.coffee").with_inner_size([1440.0, 900.0]).with_min_inner_size([1080.0, 640.0]).with_icon(icon), centered: true, ..Default::default() };
    eframe::run_native("Coffee", o, Box::new(move |cc| { let mut a = ui::App::new(&cc.egui_ctx); if !files.is_empty() { a.open(files); } Ok(Box::new(a)) })).map_err(|e| e.to_string())
}
