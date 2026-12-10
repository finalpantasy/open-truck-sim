//! Check (f): random-read microbench on a temp file (tech plan 2.2).
//!
//! `cargo run --release -p wts-jobs --example read_bench -- [FILE] [SIZE_MB] [SECONDS_PER_ROW] [IO_THREADS]`
//!
//! Defaults: `A:/dev/wts-targets/wts-jobs/read_bench.tmp`, 2048 MB, 1.0 s,
//! 8 I/O threads. The file is written, read and deleted by this program.
//!
//! Rows: 4 KB and 256 KB reads at 4 KB-aligned random offsets, for the OS
//! cache (the file was just written, so it is warm) and for unbuffered reads
//! that hit the disk:
//! - `std::fs`: blocking positional reads on the calling thread;
//! - one block per backend of [`wts_jobs::io`], at queue depth 1, 8 and 32.
//!   Queue depth N is N chains: each read ends in a streaming-class job that
//!   starts the next read of its chain, the way a loader does. The `batch`
//!   rows use [`wts_jobs::io::Io::read_many_then`] with 32 ranges per call
//!   and start the next batch when the last range of one is done.
//!
//! `us/read` is the mean time from the submit call to the start of the
//! follow-up job (for `std::fs`: the time of the read call). At depth 1,
//! the backend's value minus the `std::fs` value is what going async costs.
//! CPU % is process CPU time over wall time: 100 is one core kept busy.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wts_jobs::io::{FileHandle, Io, IoBuf, ReadBackend, ReadDone, ReadRange, ThreadedReads, read_full};
use wts_jobs::{Counter, Jobs, Priority, process_cpu_seconds};

const BATCH: usize = 32;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[allow(clippy::too_many_arguments)] // bench table row
fn row(what: &str, mode: &str, size: usize, qd: &str, secs: f64, cpu: f64, ops: u64, bytes: u64, wait_ns: u64) {
    println!(
        "| {what} | {mode} | {} KB | {qd} | {:.0} | {:.0} | {:.1} | {:.0} |",
        size / 1024,
        bytes as f64 / secs / (1 << 20) as f64,
        ops as f64 / secs,
        wait_ns as f64 / ops.max(1) as f64 / 1000.0,
        cpu / secs * 100.0
    );
}

fn bench_std(file: &FileHandle, mode: &str, size: usize, slots: u64, run: Duration, rng: &mut Rng) {
    let mut buf = IoBuf::new(size);
    let (t, cpu) = (Instant::now(), process_cpu_seconds());
    let (mut ops, mut bytes) = (0u64, 0u64);
    while t.elapsed() < run {
        let offset = rng.next() % slots * 4096;
        let n = read_full(file.file(), offset, &mut buf.whole_mut()[..size]).expect("read");
        ops += 1;
        bytes += n as u64;
    }
    let secs = t.elapsed();
    row("std::fs", mode, size, "1", secs.as_secs_f64(), process_cpu_seconds() - cpu, ops, bytes, secs.as_nanos() as u64);
}

/// What the chains of one row share.
struct Run {
    io: Io,
    file: FileHandle,
    size: usize,
    slots: u64,
    stop: AtomicBool,
    live: Counter,
    ops: AtomicU64,
    bytes: AtomicU64,
    wait_ns: AtomicU64,
    errors: AtomicU64,
    /// Batch rows: buffers of the batch in flight and how many are out.
    bufs: Mutex<Vec<IoBuf>>,
    out: AtomicUsize,
    seed: AtomicU64,
}

impl Run {
    fn count(&self, r: &ReadDone, sent: Instant) {
        self.wait_ns.fetch_add(sent.elapsed().as_nanos() as u64, Ordering::Relaxed);
        match r.result {
            Ok(n) => {
                self.ops.fetch_add(1, Ordering::Relaxed);
                self.bytes.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(_) => {
                self.errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// One chain: read, then a job that starts the next read.
fn chain(run: Arc<Run>, mut rng: Rng, buf: IoBuf) {
    if run.stop.load(Ordering::Relaxed) {
        run.live.decrement();
        return;
    }
    let offset = rng.next() % run.slots * 4096;
    let (r2, sent) = (run.clone(), Instant::now());
    run.io.read_then(&run.file, offset, run.size, buf, Priority::Streaming, "bench read", move |r| {
        r2.count(&r, sent);
        chain(r2, rng, r.buf);
    });
}

/// One batch of [`BATCH`] ranges; the job of the last range to finish starts
/// the next batch.
fn batch(run: Arc<Run>) {
    if run.stop.load(Ordering::Relaxed) {
        run.live.decrement();
        return;
    }
    let mut rng = Rng(run.seed.fetch_add(0x9E37_79B9, Ordering::Relaxed) | 1);
    let bufs = std::mem::take(&mut *run.bufs.lock().unwrap());
    run.out.store(bufs.len(), Ordering::SeqCst);
    let (r2, sent) = (run.clone(), Instant::now());
    let ranges = bufs.into_iter().map(|buf| ReadRange { offset: rng.next() % run.slots * 4096, len: run.size, buf });
    run.io.read_many_then(&run.file, ranges, Priority::Streaming, "bench batch", move |_, r| {
        r2.count(&r, sent);
        r2.bufs.lock().unwrap().push(r.buf);
        if r2.out.fetch_sub(1, Ordering::SeqCst) == 1 {
            batch(r2.clone());
        }
    });
}

#[allow(clippy::too_many_arguments)] // bench parameters
fn bench_io(io: &Io, jobs: &Jobs, file: &FileHandle, mode: &str, size: usize, qd: usize, batched: bool, slots: u64, time: Duration) {
    let run = Arc::new(Run {
        io: io.clone(),
        file: file.clone(),
        size,
        slots,
        stop: AtomicBool::new(false),
        live: Counter::new(0),
        ops: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        wait_ns: AtomicU64::new(0),
        errors: AtomicU64::new(0),
        bufs: Mutex::new(if batched { (0..BATCH).map(|_| IoBuf::new(size)).collect() } else { Vec::new() }),
        out: AtomicUsize::new(0),
        seed: AtomicU64::new(0x5DEE_CE66D),
    });
    let (t, cpu) = (Instant::now(), process_cpu_seconds());
    if batched {
        run.live.add(1);
        batch(run.clone());
    } else {
        for i in 0..qd {
            run.live.add(1);
            chain(run.clone(), Rng(0x9E37_79B9_7F4A_7C15 ^ ((i as u64 + 1) << 20)), IoBuf::new(size));
        }
    }
    std::thread::sleep(time);
    let (secs, cpu) = (t.elapsed().as_secs_f64(), process_cpu_seconds() - cpu);
    let (ops, bytes, wait) = (run.ops.load(Ordering::Relaxed), run.bytes.load(Ordering::Relaxed), run.wait_ns.load(Ordering::Relaxed));
    run.stop.store(true, Ordering::SeqCst);
    jobs.wait(&run.live);
    assert_eq!(run.errors.load(Ordering::Relaxed), 0, "read errors");
    let depth = if batched { format!("batch {BATCH}") } else { qd.to_string() };
    row("io", mode, size, &depth, secs, cpu, ops, bytes, wait);
}

fn write_file(path: &Path, mb: u64) {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("create dir");
    }
    let mut f = std::fs::File::create(path).expect("create file");
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let mut chunk = vec![0u8; 1 << 20];
    for _ in 0..mb {
        for w in chunk.chunks_exact_mut(8) {
            w.copy_from_slice(&rng.next().to_le_bytes());
        }
        f.write_all(&chunk).expect("write");
    }
    f.sync_all().expect("sync");
}

fn backends() -> Vec<Arc<dyn ReadBackend>> {
    let mut v: Vec<Arc<dyn ReadBackend>> = vec![Arc::new(ThreadedReads)];
    #[cfg(windows)]
    {
        use wts_jobs::io::{IoRingReads, IocpReads};
        v.push(Arc::new(IocpReads::new().expect("completion port")));
        v.push(Arc::new(IocpReads::with_spin(Duration::ZERO).expect("completion port")));
        match IoRingReads::new() {
            Ok(r) => v.push(Arc::new(r)),
            Err(e) => println!("no I/O ring backend: {e}"),
        }
    }
    v
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let path = PathBuf::from(a.first().map_or("A:/dev/wts-targets/wts-jobs/read_bench.tmp", |s| s.as_str()));
    let mb: u64 = a.get(1).map_or(2048, |s| s.parse().expect("SIZE_MB"));
    let run = Duration::from_secs_f64(a.get(2).map_or(1.0, |s| s.parse().expect("SECONDS")));
    let threads: usize = a.get(3).map_or(8, |s| s.parse().expect("IO_THREADS"));

    let t = Instant::now();
    write_file(&path, mb);
    println!("file {} ({mb} MB, written in {:.1} s), {threads} I/O threads, {:.1} s per row", path.display(), t.elapsed().as_secs_f64(), run.as_secs_f64());

    let jobs = Jobs::new(4);
    let header = || {
        println!("| path | cache | read | queue depth | MB/s | reads/s | us/read | CPU % |");
        println!("|---|---|---|---|---|---|---|---|");
    };
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let slots_for = |size: usize| (mb << 20) / 4096 - (size as u64 / 4096);
    {
        println!("\nblocking reads on the calling thread");
        header();
        let io = Io::with_backend(&jobs, 1, false, Arc::new(ThreadedReads));
        for mode in ["OS cache", "unbuffered"] {
            let file = if mode == "OS cache" { io.open(&path) } else { io.open_unbuffered(&path) }.expect("open");
            for size in [4096usize, 256 * 1024] {
                bench_std(&file, mode, size, slots_for(size), run, &mut rng);
            }
        }
        io.shutdown();
    }
    for backend in backends() {
        let io = Io::with_backend(&jobs, threads, true, backend);
        println!("\nbackend: {}", io.backend_name());
        header();
        for mode in ["OS cache", "unbuffered"] {
            let file = if mode == "OS cache" { io.open(&path) } else { io.open_unbuffered(&path) }.expect("open");
            for size in [4096usize, 256 * 1024] {
                for qd in [1usize, 8, 32] {
                    bench_io(&io, &jobs, &file, mode, size, qd, false, slots_for(size), run);
                }
                if size == 4096 {
                    bench_io(&io, &jobs, &file, mode, size, BATCH, true, slots_for(size), run);
                }
            }
        }
        io.shutdown();
    }
    jobs.shutdown();
    std::fs::remove_file(&path).expect("remove file");
}
