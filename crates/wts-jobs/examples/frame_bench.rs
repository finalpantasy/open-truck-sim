//! The frame pattern: a burst of frame-critical work, then nothing until the
//! next frame. `job_bench` times back-to-back batches, where the workers are
//! always awake; a game frame is the other case, where they have gone to
//! sleep in between and must be woken.
//!
//! `cargo run --release -p wts-jobs --example frame_bench [workers]`
//!
//! Each frame the main thread runs one `par_for` over 256 items (about 10 us
//! of arithmetic each, 2.6 ms on one core), then idles to the next frame
//! start. Printed per frame period: the loop's wall time (median, p99), the
//! speed-up over one core, and the CPU time the whole process used per frame
//! against the work itself (what waking, spinning and stealing cost). Last:
//! the CPU an idle pool uses.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use wts_jobs::{Jobs, Priority, process_cpu_seconds};

const ITEMS: usize = 256;

fn work(i: usize) -> u64 {
    let mut x = i as u64 + 1;
    for _ in 0..12_000 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        x ^= x >> 29;
    }
    x
}

fn q(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p) as usize]
}

fn main() {
    let workers: usize = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(0);
    let sink = AtomicU64::new(0);
    // One core, no jobs.
    let mut serial = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        for i in 0..ITEMS {
            sink.fetch_add(work(i), Ordering::Relaxed);
        }
        serial.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let serial_ms = q(&mut serial, 0.5);
    let jobs = Jobs::new(workers);
    println!("{} workers; the loop on one core: {serial_ms:.3} ms", jobs.worker_count());
    println!("| frame period | chunk | loop median ms | loop p99 ms | speed-up | process CPU ms per frame | of it work |");
    println!("|---|---|---|---|---|---|---|");
    for period_us in [0u64, 2000, 8000, 16000] {
        for chunk in [1usize, 8, 32] {
            let frames = 3_000_000u64.checked_div(period_us).map_or(3000, |n| n as usize);
            let mut wall = Vec::with_capacity(frames);
            let cpu0 = process_cpu_seconds();
            let mut next = Instant::now();
            for _ in 0..frames {
                let t = Instant::now();
                jobs.par_for_at(Priority::FrameCritical, "frame loop", 0..ITEMS, chunk, |r| {
                    let mut s = 0u64;
                    for i in r {
                        s = s.wrapping_add(work(i));
                    }
                    sink.fetch_add(s, Ordering::Relaxed);
                });
                wall.push(t.elapsed().as_secs_f64() * 1e3);
                next += Duration::from_micros(period_us);
                // Idle to the next frame the way a frame thread waits for the GPU: asleep.
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
            let cpu_ms = (process_cpu_seconds() - cpu0) * 1e3 / frames as f64;
            let (m, p) = (q(&mut wall, 0.5), q(&mut wall, 0.99));
            println!("| {:.0} ms | {chunk} | {m:.3} | {p:.3} | {:.1}x | {cpu_ms:.2} | {:.0}% |", period_us as f64 / 1e3, serial_ms / m, 100.0 * serial_ms / cpu_ms.max(1e-9));
        }
    }
    let cpu0 = process_cpu_seconds();
    std::thread::sleep(Duration::from_secs(2));
    println!("idle pool: {:.2}% of one core over 2 s", (process_cpu_seconds() - cpu0) / 2.0 * 100.0);
    std::hint::black_box(sink.load(Ordering::Relaxed));
    jobs.shutdown();
}
