//! Playback sound. The number of samples the speakers have taken is the clock for the picture.
use crate::{media::Mixer, model::Project};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RATE: f64 = 48000.0;
#[derive(Default)]
struct Shared { queue: Mutex<VecDeque<[f32; 2]>>, taken: AtomicU64, stop: AtomicBool, ready: AtomicBool, failed: Mutex<Option<String>> }
pub struct Player { shared: Arc<Shared>, project: Arc<Mutex<Arc<Project>>>, from: f64, stream: Option<cpal::Stream>, wall: Option<Instant> }

impl Player {
    pub fn start(p: Arc<Project>, from: f64) -> Player {
        let shared = Arc::new(Shared::default());
        let project = Arc::new(Mutex::new(p));
        let (s, pr) = (shared.clone(), project.clone());
        std::thread::spawn(move || {
            let mut m = Mixer::new();
            let mut at = (from * RATE).round() as u64;
            let mut seen: Option<Arc<Project>> = None;
            while !s.stop.load(Relaxed) {
                let p = pr.lock().map(|p| p.clone()).unwrap_or_default();
                if seen.as_ref().is_none_or(|o| !Arc::ptr_eq(o, &p)) { if let Err(e) = m.prepare(&p) { if let Ok(mut f) = s.failed.lock() { *f = Some(e); } } seen = Some(p.clone()); }
                if s.queue.lock().map(|q| q.len()).unwrap_or(0) > 9600 { s.ready.store(true, Relaxed); std::thread::sleep(Duration::from_millis(8)); continue; }
                let mut buf = [[0f32; 2]; 2048];
                m.mix(&p, at, &mut buf);
                at += buf.len() as u64;
                if let Ok(mut q) = s.queue.lock() { q.extend(buf); }
            }
        });
        let stream = open(shared.clone());
        Player { shared, project, from, stream, wall: None }
    }
    pub fn update(&self, p: Arc<Project>) { if let Ok(mut g) = self.project.lock() { *g = p; } }
    /// Project time being heard now. Stands still while the sound is being prepared.
    pub fn time(&mut self) -> f64 {
        if self.stream.is_some() { return self.from + self.shared.taken.load(Relaxed) as f64 / RATE; }
        if !self.shared.ready.load(Relaxed) { return self.from; } // no sound device: go by the wall clock
        self.from + self.wall.get_or_insert_with(Instant::now).elapsed().as_secs_f64()
    }
    pub fn error(&self) -> Option<String> { self.shared.failed.lock().ok()?.take() }
}
impl Drop for Player { fn drop(&mut self) { self.shared.stop.store(true, Relaxed); } }

fn open(s: Arc<Shared>) -> Option<cpal::Stream> {
    let dev = cpal::default_host().default_output_device()?;
    let def = dev.default_output_config().ok()?;
    let (ch, step) = (def.channels() as usize, RATE / def.sample_rate() as f64);
    let cfg = cpal::StreamConfig { channels: def.channels(), sample_rate: def.sample_rate(), buffer_size: cpal::BufferSize::Default };
    let (mut a, mut b, mut frac) = ([0f32; 2], [0f32; 2], 1.0f64);
    let st = dev.build_output_stream(&cfg, move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
        let Ok(mut q) = s.queue.lock() else { return out.fill(0.0) };
        if !s.ready.load(Relaxed) { return out.fill(0.0); }
        let mut n = 0;
        for fr in out.chunks_mut(ch) {
            while frac >= 1.0 { a = b; b = match q.pop_front() { Some(v) => { n += 1; v } None => [0.0; 2] }; frac -= 1.0; }
            let k = frac as f32;
            let v = [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];
            for (i, o) in fr.iter_mut().enumerate() { *o = if ch == 1 { (v[0] + v[1]) / 2.0 } else if i < 2 { v[i] } else { 0.0 }; }
            frac += step;
        }
        s.taken.fetch_add(n, Relaxed);
    }, |_| {}, None).ok()?;
    st.play().ok()?;
    Some(st)
}
