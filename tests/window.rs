//! Drives the real window without a screen: opens files, clicks, and saves pictures to look at.
use coffee::ui::{App, Tab};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn make(dir: &Path, name: &str, args: &str) -> PathBuf {
    let f = dir.join(name);
    let ok = std::process::Command::new("ffmpeg").args(["-y", "-v", "error"]).args(args.split(' ')).arg(&f).status().unwrap().success();
    assert!(ok, "{name}");
    f
}
fn wait(h: &mut Harness<App>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !done(h.state()) { assert!(t.elapsed() < Duration::from_secs(60), "waited too long for {what}"); h.step(); std::thread::sleep(Duration::from_millis(20)); }
    for _ in 0..12 { h.step(); std::thread::sleep(Duration::from_millis(40)); }
}
fn shot(h: &mut Harness<App>, name: &str) { if let Some(d) = std::env::var_os("SHOTS") { h.render().unwrap().save(Path::new(&d).join(format!("{name}.png"))).unwrap(); } }

#[test]
fn edit_a_video_and_a_photo() {
    let dir = std::env::temp_dir().join(format!("coffee-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // this is the only test in the file, so nothing else reads the environment meanwhile
    unsafe { std::env::set_var("COFFEE_DATA", dir.join("data")); std::env::set_var("COFFEE_CACHE", dir.join("cache")); }
    let a = make(&dir, "Morning.mp4", "-f lavfi -i gradients=s=1280x720:c0=0x20304a:c1=0xe08a4a:c2=0xf6d9a0:nb_colors=3:d=5:speed=0.02:seed=4 -f lavfi -i sine=330:d=5 -pix_fmt yuv420p -c:a aac");
    let b = make(&dir, "Test pattern.mp4", "-f lavfi -i testsrc2=s=1280x720:d=4 -pix_fmt yuv420p");
    let c = make(&dir, "photo.png", "-f lavfi -i mandelbrot=s=1500x1000:start_scale=1.2 -frames:v 1");

    let mut h = Harness::builder().with_size([1440.0, 900.0]).with_max_steps(4).build_eframe(|cc| App::new(&cc.egui_ctx));
    h.step();
    shot(&mut h, "0-empty");
    h.state_mut().open(vec![a, b]);
    wait(&mut h, "video import", |a| a.video.project().clips.len() == 2 && !a.video.busy());
    h.state_mut().video.seek(2.0);
    h.step();
    h.key_press(egui::Key::T); h.step();
    h.key_press(egui::Key::Q); h.step();
    assert_eq!(h.state().video.project().clips.len(), 3);
    let first = h.state().video.project().clips[0].id.clone();
    h.state_mut().video.select(&first);
    h.step();
    h.get_by_label("Split").click(); h.step();
    assert_eq!(h.state().video.project().clips.len(), 4, "split at the playhead");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z); h.step(); h.step();
    assert_eq!(h.state().video.project().clips.len(), 3, "undo");
    h.state_mut().video.select(&first);
    h.get_by_label("Looks").click(); h.step();
    h.get_by_label("Gobi").click(); h.step();
    assert_eq!(h.state().video.project().clip(&first).unwrap().look, "gobi");
    wait(&mut h, "frame", |a| !a.video.busy());
    shot(&mut h, "1-video");
    h.key_press(egui::Key::Space);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(2) { h.step(); std::thread::sleep(Duration::from_millis(16)); }
    h.key_press(egui::Key::Space); h.step();
    h.get_by_label("Export").click(); h.step(); h.step();
    shot(&mut h, "2-export");
    h.get_all_by_label("Cancel").next().unwrap().click(); h.step(); h.step();

    h.state_mut().tab = Tab::Photo;
    h.state_mut().open(vec![c]);
    wait(&mut h, "photo", |a| a.photo.ready());
    h.get_by_label("Latte").click(); h.step();
    h.get_by_label("Circle mask").click(); h.step();
    wait(&mut h, "render", |a| a.photo.ready());
    shot(&mut h, "3-photo");
    for (add, name) in [("+ Shape", "Shape"), ("+ Text", "Text"), ("+ Paint", "Paint")] { h.get_by_label(add).click(); h.step(); h.step(); assert!(h.query_all_by_label(name).next().is_some(), "{name} is in the list"); }
    let (a, b) = (egui::pos2(420.0, 420.0), egui::pos2(900.0, 560.0));
    h.drag_at(a); h.step();
    for i in 1..=12 { h.hover_at(a + (b - a) * (i as f32 / 12.0) + egui::vec2(0.0, (i as f32).sin() * 40.0)); h.step(); }
    h.drop_at(b); h.step();
    assert_eq!(h.state().photo.strokes(), 1, "dragging paints one stroke");
    wait(&mut h, "layers", |a| a.photo.ready());
    shot(&mut h, "3b-layers");
    h.get_by_label("Crop").click(); h.step();
    h.get_by_label("4:5").click(); h.step();
    wait(&mut h, "render", |a| a.photo.ready());
    shot(&mut h, "4-crop");
    h.get_by_label("Монгол").click(); h.step();
    for _ in 0..4 { h.step(); }
    shot(&mut h, "5-mongolian");
    let _ = std::fs::remove_dir_all(&dir);
}
