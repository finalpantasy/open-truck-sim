//! Sound card output through `cpal` (Apache-2.0): WASAPI on Windows, ALSA on
//! Linux, CoreAudio on macOS.
//!
//! The device's callback thread is the mixer's thread: each callback calls
//! [`Mixer::render`] and copies the stereo result to the device's channels.
//! The mixer runs at the device's own sample rate, so nothing is resampled
//! twice.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::mixer::{self, Config, Handle, Mixer};

/// Frames rendered per inner step of a callback (a callback of any size is cut into these).
const CHUNK: usize = 1024;

/// An open output device. Sound stops when this is dropped.
pub struct Output {
    _stream: cpal::Stream,
    pub device_name: String,
    pub rate: u32,
    pub channels: u16,
    /// How the callbacks ran so far.
    pub timing: Arc<CallbackTiming>,
}

/// Opens the default output device and starts a mixer on its callback
/// thread. `config.rate` is replaced by the device's rate.
pub fn open(config: Config) -> Result<(Handle, Output)> {
    let host = cpal::default_host();
    let device = host.default_output_device().context("no sound output device")?;
    let device_name = device.description().map_or_else(|_| "?".into(), |d| d.name().to_string());
    let supported = device.default_output_config().with_context(|| format!("{device_name}: no default output format"))?;
    let format = supported.sample_format();
    let stream_config: cpal::StreamConfig = supported.into();
    let rate = stream_config.sample_rate;
    let channels = stream_config.channels;
    let (handle, mixer) = mixer::new(Config { rate, ..config });
    let timing = Arc::new(CallbackTiming::default());
    let on_error = {
        let timing = timing.clone();
        move |e| {
            timing.errors.fetch_add(1, Ordering::Relaxed);
            eprintln!("audio device: {e}");
        }
    };
    let stream = match format {
        cpal::SampleFormat::F32 => {
            let mut feed = Feed::new(mixer, channels, rate, timing.clone());
            device.build_output_stream(stream_config, move |out: &mut [f32], _: &cpal::OutputCallbackInfo| feed.fill(out, |s| s), on_error, None)
        }
        cpal::SampleFormat::I16 => {
            let mut feed = Feed::new(mixer, channels, rate, timing.clone());
            device.build_output_stream(stream_config, move |out: &mut [i16], _: &cpal::OutputCallbackInfo| feed.fill(out, |s| (s * 32767.0) as i16), on_error, None)
        }
        cpal::SampleFormat::U16 => {
            let mut feed = Feed::new(mixer, channels, rate, timing.clone());
            device.build_output_stream(stream_config, move |out: &mut [u16], _: &cpal::OutputCallbackInfo| feed.fill(out, |s| ((s * 32767.0) as i32 + 32768) as u16), on_error, None)
        }
        other => bail!("{device_name}: sample format {other:?} is not supported"),
    }
    .map_err(|e| anyhow!("{device_name}: {e}"))?;
    stream.play().map_err(|e| anyhow!("{device_name}: {e}"))?;
    Ok((handle, Output { _stream: stream, device_name, rate, channels, timing }))
}

/// The mixer plus the scratch buffer the callback renders into.
struct Feed {
    mixer: Mixer,
    channels: usize,
    scratch: Box<[f32]>,
    rate: u32,
    timing: Arc<CallbackTiming>,
    last_start: Option<Instant>,
    last_frames: usize,
    first_start: Option<Instant>,
    /// Join "Pro Audio" on the first callback (`OTS_AUDIO_MMCSS=0` turns it off, to compare).
    mmcss: bool,
}

impl Feed {
    fn new(mixer: Mixer, channels: u16, rate: u32, timing: Arc<CallbackTiming>) -> Feed {
        Feed { mixer, channels: usize::from(channels).max(1), scratch: vec![0.0; CHUNK * 2].into_boxed_slice(), rate, timing, last_start: None, last_frames: 0, first_start: None, mmcss: std::env::var("OTS_AUDIO_MMCSS").map_or(true, |v| v != "0") }
    }

    /// One device callback: `out` holds `channels` samples per frame.
    fn fill<T: Copy>(&mut self, out: &mut [T], convert: impl Fn(f32) -> T) {
        let _zone = tracy_client::Client::running().map(|c| c.span(callback_zone(), 0));
        let cycles = thread_cycles();
        let ch = self.channels;
        let silence = convert(0.0);
        let started = Instant::now();
        let rate = u64::from(self.rate);
        let buffer_ns = move |frames: usize| frames as u64 * 1_000_000_000 / rate;
        if let Some(last) = self.last_start {
            let gap = started.duration_since(last).as_nanos() as u64;
            self.timing.gaps.add(gap);
            self.timing.worst_gap_ns.fetch_max(gap, Ordering::Relaxed);
            // The device asked later than twice the sound it was last given lasts (plus 5 ms).
            if gap > 2 * buffer_ns(self.last_frames) + 5_000_000 {
                self.timing.late.fetch_add(1, Ordering::Relaxed);
            }
        }
        if self.first_start.is_none() {
            // Once, on the device's own thread: join the system's audio scheduling class.
            let (priority, mmcss) = if self.mmcss { join_pro_audio() } else { (thread_priority(), false) };
            self.timing.priority.store(i64::from(priority), Ordering::Relaxed);
            self.timing.mmcss.store(mmcss, Ordering::Relaxed);
        }
        self.last_start = Some(started);
        let first = *self.first_start.get_or_insert(started);
        self.last_frames = out.len() / ch;
        for part in out.chunks_mut(CHUNK * ch) {
            let frames = part.len() / ch;
            let stereo = &mut self.scratch[..frames * 2];
            self.mixer.render(stereo);
            for (frame, s) in part.chunks_exact_mut(ch).zip(stereo.chunks_exact(2)) {
                if ch == 1 {
                    frame[0] = convert((s[0] + s[1]) * 0.5);
                } else {
                    frame[0] = convert(s[0]);
                    frame[1] = convert(s[1]);
                    for extra in &mut frame[2..] {
                        *extra = silence;
                    }
                }
            }
        }
        let took = started.elapsed().as_nanos() as u64;
        let t = &self.timing;
        t.callbacks.fetch_add(1, Ordering::Relaxed);
        t.frames.fetch_add(self.last_frames as u64, Ordering::Relaxed);
        t.total_ns.fetch_add(took, Ordering::Relaxed);
        let cpu = thread_cycles().wrapping_sub(cycles);
        t.total_cycles.fetch_add(cpu, Ordering::Relaxed);
        t.durations.add(took);
        if t.worst_ns.fetch_max(took, Ordering::Relaxed) < took {
            t.worst_cycles.store(cpu, Ordering::Relaxed);
            t.worst_at_ns.store(started.duration_since(first).as_nanos() as u64, Ordering::Relaxed);
        }
        if took > STALL_NS {
            let i = t.stall_count.fetch_add(1, Ordering::Relaxed) as usize;
            if let Some(s) = t.stalls.get(i) {
                s[0].store(started.duration_since(first).as_nanos() as u64, Ordering::Relaxed);
                s[1].store(took, Ordering::Relaxed);
                s[2].store(cpu, Ordering::Relaxed);
            }
        }
        // Filling the buffer took longer than the buffer plays: the device ran dry.
        if took > buffer_ns(self.last_frames) {
            t.overruns.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// A callback that takes longer than this goes into [`CallbackTiming::stalls`].
const STALL_NS: u64 = 20_000_000;

/// The Tracy zone around one whole device callback (the mix inside it has its own).
fn callback_zone() -> &'static tracy_client::SpanLocation {
    tracy_client::span_location!("audio callback")
}

/// CPU cycles this thread has run so far (0 where the system does not say).
/// A callback whose wall time is long but whose cycles are few was held up by
/// the system (preempted, a page fault, a driver), not slowed by its own work.
#[cfg(windows)]
fn thread_cycles() -> u64 {
    let mut c = 0u64;
    // SAFETY: GetCurrentThread returns a pseudo-handle that needs no closing; `c` is a valid u64 to write.
    unsafe { windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime(windows_sys::Win32::System::Threading::GetCurrentThread(), &mut c) };
    c
}

#[cfg(not(windows))]
fn thread_cycles() -> u64 {
    0
}

/// Registers the calling thread with the Multimedia Class Scheduler as "Pro
/// Audio", the class Windows gives audio threads so they keep running when
/// every core is busy; returns the thread's priority before, and whether the
/// registration took. The handle is never reverted: the thread is the device's
/// and ends with the stream.
#[cfg(windows)]
fn join_pro_audio() -> (i32, bool) {
    use windows_sys::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, GetCurrentThread, GetThreadPriority};
    const TASK: [u16; 10] = [80, 114, 111, 32, 65, 117, 100, 105, 111, 0]; // "Pro Audio"
    let mut index = 0u32;
    // SAFETY: TASK is a NUL-terminated UTF-16 string that outlives the call; `index` is a valid u32 to write.
    unsafe {
        let before = GetThreadPriority(GetCurrentThread());
        let handle = AvSetMmThreadCharacteristicsW(TASK.as_ptr(), &mut index);
        (before, !handle.is_null())
    }
}

#[cfg(windows)]
fn thread_priority() -> i32 {
    // SAFETY: a pseudo-handle to the calling thread.
    unsafe { windows_sys::Win32::System::Threading::GetThreadPriority(windows_sys::Win32::System::Threading::GetCurrentThread()) }
}

#[cfg(not(windows))]
fn thread_priority() -> i32 {
    0
}

#[cfg(not(windows))]
fn join_pro_audio() -> (i32, bool) {
    (0, false)
}

/// Durations counted in quarter-octave buckets from 1 us (bucket 0 is under
/// 1 us; the last holds everything over about 8.6 s). Atomics only, so the
/// audio thread can write it.
#[derive(Debug)]
pub struct Histogram([AtomicU64; Histogram::BUCKETS]);

impl Default for Histogram {
    fn default() -> Self {
        Histogram(std::array::from_fn(|_| AtomicU64::new(0)))
    }
}

impl Histogram {
    pub const BUCKETS: usize = 96;

    fn bucket(ns: u64) -> usize {
        if ns < 1000 {
            return 0;
        }
        ((((ns as f64) / 1000.0).log2() * 4.0) as usize + 1).min(Self::BUCKETS - 1)
    }

    /// The largest duration bucket `b` holds, in ns.
    fn upper_ns(b: usize) -> f64 {
        1000.0 * 2f64.powf(b as f64 / 4.0)
    }

    pub fn add(&self, ns: u64) {
        self.0[Self::bucket(ns)].fetch_add(1, Ordering::Relaxed);
    }

    /// The duration below which a fraction `q` of the counts lie, rounded up
    /// to its bucket's top (within 19 %). 0 when empty.
    pub fn quantile_ns(&self, q: f64) -> f64 {
        let counts: [u64; Self::BUCKETS] = std::array::from_fn(|i| self.0[i].load(Ordering::Relaxed));
        let total: u64 = counts.iter().sum();
        if total == 0 {
            return 0.0;
        }
        let need = (q * total as f64).ceil().max(1.0) as u64;
        let mut seen = 0;
        for (b, &c) in counts.iter().enumerate() {
            seen += c;
            if seen >= need {
                return Self::upper_ns(b);
            }
        }
        Self::upper_ns(Self::BUCKETS - 1)
    }
}

/// How the device callbacks ran. Written by the audio thread with atomics
/// only; read from any thread.
///
/// WASAPI does not report underruns, so two counts stand in for them:
/// - `overruns`: callbacks that took longer to fill their buffer than the
///   buffer plays for. The device certainly ran dry.
/// - `late`: callbacks that started more than twice the previous buffer's
///   play time plus 5 ms after the previous one. The audio thread was kept
///   from running; the device probably ran dry.
#[derive(Debug, Default)]
pub struct CallbackTiming {
    pub callbacks: AtomicU64,
    pub frames: AtomicU64,
    pub total_ns: AtomicU64,
    pub worst_ns: AtomicU64,
    pub worst_gap_ns: AtomicU64,
    pub overruns: AtomicU64,
    pub late: AtomicU64,
    /// Stream errors the device reported.
    pub errors: AtomicU64,
    /// Thread CPU cycles over all callbacks, and in the worst one.
    pub total_cycles: AtomicU64,
    pub worst_cycles: AtomicU64,
    /// When the worst callback started, from the first callback.
    pub worst_at_ns: AtomicU64,
    /// Callback durations and the waits between callback starts.
    pub durations: Histogram,
    pub gaps: Histogram,
    /// Callbacks over 20 ms: how many, and the first 16 as (start from the
    /// first callback, wall ns, thread cycles).
    pub stall_count: AtomicU64,
    pub stalls: [[AtomicU64; 3]; 16],
    /// The callback thread's priority before it joined "Pro Audio", and whether it joined.
    pub priority: std::sync::atomic::AtomicI64,
    pub mmcss: std::sync::atomic::AtomicBool,
}

impl CallbackTiming {
    /// Thread CPU time of `cycles`, at the mean cycle rate of all callbacks.
    fn cpu_ns(&self, cycles: u64) -> f64 {
        let ns = self.total_ns.load(Ordering::Relaxed) as f64;
        let cy = self.total_cycles.load(Ordering::Relaxed) as f64;
        if cy > 0.0 { cycles as f64 * ns / cy } else { f64::NAN }
    }

    /// The callbacks over 20 ms, one per line: start, wall, CPU (ms).
    pub fn stall_report(&self) -> String {
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let n = (get(&self.stall_count) as usize).min(self.stalls.len());
        let mut s = format!(
            "thread priority {} at the first callback, MMCSS Pro Audio {}; audio callbacks over 20 ms: {}",
            self.priority.load(Ordering::Relaxed),
            if self.mmcss.load(Ordering::Relaxed) { "joined" } else { "not joined" },
            get(&self.stall_count)
        );
        for st in &self.stalls[..n] {
            s += &format!("\n  at {:.2} s: {:.1} ms wall, {:.2} ms of thread CPU", get(&st[0]) as f64 / 1e9, get(&st[1]) as f64 / 1e6, self.cpu_ns(get(&st[2])) / 1e6);
        }
        s
    }
}

impl std::fmt::Display for CallbackTiming {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let n = get(&self.callbacks).max(1);
        write!(
            f,
            "{} callbacks, {:.1} frames each; callback mean {:.1} us, p99 {:.0} us, p99.9 {:.0} us, worst {:.1} us ({:.1} us of it on the CPU, at {:.2} s); wait between callbacks p99 {:.2} ms, longest {:.2} ms; underruns: {} overran their buffer, {} came late; device errors {}",
            get(&self.callbacks),
            get(&self.frames) as f64 / n as f64,
            get(&self.total_ns) as f64 / n as f64 / 1e3,
            self.durations.quantile_ns(0.99) / 1e3,
            self.durations.quantile_ns(0.999) / 1e3,
            get(&self.worst_ns) as f64 / 1e3,
            self.cpu_ns(get(&self.worst_cycles)) / 1e3,
            get(&self.worst_at_ns) as f64 / 1e9,
            self.gaps.quantile_ns(0.99) / 1e6,
            get(&self.worst_gap_ns) as f64 / 1e6,
            get(&self.overruns),
            get(&self.late),
            get(&self.errors)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_quantiles_land_in_the_right_bucket() {
        let h = Histogram::default();
        for _ in 0..990 {
            h.add(400_000);
        }
        for _ in 0..10 {
            h.add(300_000_000);
        }
        let p99 = h.quantile_ns(0.99);
        assert!((400_000.0..=400_000.0 * 1.19).contains(&p99), "{p99}");
        let p999 = h.quantile_ns(0.999);
        assert!((300e6..=300e6 * 1.19).contains(&p999), "{p999}");
        assert_eq!(Histogram::default().quantile_ns(0.99), 0.0);
    }

    #[test]
    fn a_new_thread_joins_pro_audio_on_windows() {
        let (_, joined) = std::thread::spawn(join_pro_audio).join().unwrap();
        assert_eq!(joined, cfg!(windows));
    }

    #[test]
    fn thread_cycles_count_up_while_working() {
        let a = thread_cycles();
        let mut x = 0u64;
        for i in 0..2_000_000u64 {
            x = x.wrapping_mul(31).wrapping_add(i);
        }
        std::hint::black_box(x);
        let b = thread_cycles();
        if cfg!(windows) {
            assert!(b > a, "{a} {b}");
        }
    }
}
