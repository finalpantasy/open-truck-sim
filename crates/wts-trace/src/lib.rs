//! Tracing for every system.
//!
//! [`zone!`] opens a Tracy zone (seen live in the Tracy profiler when one is
//! connected; the client runs on demand, so it costs almost nothing when none
//! is) and also adds the zone's wall time to an in-process recorder. At each
//! [`frame_mark`] the recorder closes one frame: every zone's total for that
//! frame is kept, and [`report`] turns the history into per-system numbers
//! (mean, p50, p95, p99, max in milliseconds per frame).
//!
//! Zones that run on several worker threads in one frame are summed, so their
//! number is CPU time, not wall time. GPU pass times come in through
//! [`gpu_time`] (Vulkan timestamp queries) and are kept the same way.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

pub use tracy_client;

pub mod cost;
pub mod load;
pub mod threads;

struct Recorder {
    /// Zone name: (time this frame in ns, calls this frame, per-frame ms).
    zones: BTreeMap<&'static str, (u64, u32, Vec<f32>)>,
    frames: u32,
    last_mark: Option<Instant>,
    frame_ms: Vec<f32>,
}

static RECORDER: Mutex<Recorder> = Mutex::new(Recorder {
    zones: BTreeMap::new(),
    frames: 0,
    last_mark: None,
    frame_ms: Vec::new(),
});

/// Starts the Tracy client (on demand) and names the calling thread.
pub fn init(thread_name: &str) {
    let c = tracy_client::Client::start();
    c.set_thread_name(thread_name);
}

/// Names the calling thread in Tracy (job workers call this once).
pub fn thread_name(name: &str) {
    if let Some(c) = tracy_client::Client::running() {
        c.set_thread_name(name);
    }
}

/// Adds `ns` to zone `name` in the open frame.
pub fn record(name: &'static str, ns: u64) {
    let mut r = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    let frames = r.frames as usize;
    let z = r.zones.entry(name).or_insert_with(|| (0, 0, vec![0.0; frames]));
    z.0 += ns;
    z.1 += 1;
}

/// A GPU pass time for the open frame, from timestamp queries.
pub fn gpu_time(name: &'static str, ms: f64) {
    record(name, (ms * 1e6) as u64);
}

/// Closes the open frame (Tracy frame mark plus the recorder's frame).
pub fn frame_mark() {
    if let Some(c) = tracy_client::Client::running() {
        c.frame_mark();
    }
    let mut r = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some(last) = r.last_mark {
        let ms = now.duration_since(last).as_secs_f32() * 1000.0;
        r.frame_ms.push(ms);
    }
    r.last_mark = Some(now);
    r.frames += 1;
    for z in r.zones.values_mut() {
        z.2.push(z.0 as f32 / 1e6);
        z.0 = 0;
        z.1 = 0;
    }
}

/// Forgets every frame so far (call after warm-up frames).
pub fn reset() {
    let mut r = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    r.zones.clear();
    r.frames = 0;
    r.frame_ms.clear();
    r.last_mark = None;
}

/// Per-zone statistics over the recorded frames, in milliseconds.
#[derive(Debug, Clone)]
pub struct ZoneStats {
    pub name: &'static str,
    pub frames: usize,
    pub mean: f32,
    pub p50: f32,
    pub p95: f32,
    pub p99: f32,
    pub max: f32,
}

fn stats(name: &'static str, v: &[f32]) -> ZoneStats {
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    let q = |p: f32| if s.is_empty() { 0.0 } else { s[((s.len() - 1) as f32 * p).round() as usize] };
    ZoneStats {
        name,
        frames: s.len(),
        mean: if s.is_empty() { 0.0 } else { s.iter().sum::<f32>() / s.len() as f32 },
        p50: q(0.5),
        p95: q(0.95),
        p99: q(0.99),
        max: s.last().copied().unwrap_or(0.0),
    }
}

/// Wall time between frame marks first, then every zone.
pub fn report() -> Vec<ZoneStats> {
    let r = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = vec![stats("frame (wall, mark to mark)", &r.frame_ms)];
    for (name, z) in &r.zones {
        out.push(stats(name, &z.2));
    }
    out
}

/// The report as an aligned text table.
pub fn report_table() -> String {
    let mut s = format!("{:<40} {:>6} {:>8} {:>8} {:>8} {:>8} {:>8}\n", "zone (ms per frame)", "frames", "mean", "p50", "p95", "p99", "max");
    for z in report() {
        s += &format!(
            "{:<40} {:>6} {:>8.3} {:>8.3} {:>8.3} {:>8.3} {:>8.3}\n",
            z.name, z.frames, z.mean, z.p50, z.p95, z.p99, z.max
        );
    }
    s
}

/// Guard that ends a recorder zone when dropped.
pub struct ZoneTimer {
    name: &'static str,
    start: Instant,
}

impl ZoneTimer {
    pub fn new(name: &'static str) -> Self {
        ZoneTimer { name, start: Instant::now() }
    }
}

impl Drop for ZoneTimer {
    fn drop(&mut self) {
        record(self.name, self.start.elapsed().as_nanos() as u64);
    }
}

/// Opens a zone until the end of the enclosing block: a Tracy span plus a
/// recorder entry of the same name.
#[macro_export]
macro_rules! zone {
    ($name:literal) => {
        let _wts_tracy = $crate::tracy_client::span!($name);
        let _wts_thread = $crate::threads::Scope::new($name);
        let _wts_timer = $crate::ZoneTimer::new($name);
    };
}

/// A Tracy-only span for fine-grained work (per job, per file), which the
/// recorder does not keep.
#[macro_export]
macro_rules! span {
    ($name:literal) => {
        let _wts_tracy = $crate::tracy_client::span!($name);
        let _wts_thread = $crate::threads::Scope::new($name);
    };
}
