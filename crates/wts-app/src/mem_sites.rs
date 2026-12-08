//! `--features mem-sites`: a global allocator that names who holds the heap.
//!
//! Every allocation counts toward the live total. An allocation of `OTS_MEM_SITES_MIN_KIB`
//! (default 64) or more also records its call stack (unresolved, cheap), and `report` prints the
//! call sites that hold the most live bytes, resolved to our own crates' frames. A realloc counts
//! as a free and a new allocation, so a growing `Vec` lands on the site that grew it.
//! Off by default: the normal build has no global allocator of its own.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

const FRAMES: usize = 24;

thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

static LIVE: AtomicI64 = AtomicI64::new(0);
static LIVE_BIG: AtomicI64 = AtomicI64::new(0);
static MIN: AtomicUsize = AtomicUsize::new(0);

struct Site {
    ips: [usize; FRAMES],
    frames: usize,
    live: i64,
    count: i64,
    peak: i64,
}

#[derive(Default)]
struct Book {
    /// Big allocation address -> (site key, size).
    big: HashMap<usize, (u64, usize)>,
    sites: HashMap<u64, Site>,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);

pub struct Allocator;

fn min_bytes() -> usize {
    let m = MIN.load(Ordering::Relaxed);
    if m != 0 {
        return m;
    }
    // Read once; the env read itself allocates, so it runs with INSIDE set by the caller.
    let kib = std::env::var("OTS_MEM_SITES_MIN_KIB").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(64).max(1);
    MIN.store(kib * 1024, Ordering::Relaxed);
    kib * 1024
}

fn note_alloc(ptr: *mut u8, size: usize) {
    if ptr.is_null() {
        return;
    }
    LIVE.fetch_add(size as i64, Ordering::Relaxed);
    if INSIDE.replace(true) {
        return;
    }
    if size >= min_bytes() {
        LIVE_BIG.fetch_add(size as i64, Ordering::Relaxed);
        let mut ips = [0usize; FRAMES];
        let mut frames = 0;
        let mut skip = 3; // this function, the allocator, __rust_alloc
        backtrace::trace(|f| {
            if skip > 0 {
                skip -= 1;
                return true;
            }
            ips[frames] = f.ip() as usize;
            frames += 1;
            frames < FRAMES
        });
        let mut h = std::collections::hash_map::DefaultHasher::new();
        ips[..frames].hash(&mut h);
        let key = h.finish();
        let mut book = BOOK.lock().unwrap_or_else(|e| e.into_inner());
        let book = book.get_or_insert_with(Book::default);
        book.big.insert(ptr as usize, (key, size));
        let s = book.sites.entry(key).or_insert(Site { ips, frames, live: 0, count: 0, peak: 0 });
        s.live += size as i64;
        s.count += 1;
        s.peak = s.peak.max(s.live);
    }
    INSIDE.set(false);
}

fn note_free(ptr: *mut u8, size: usize) {
    LIVE.fetch_sub(size as i64, Ordering::Relaxed);
    if INSIDE.replace(true) {
        return;
    }
    if size < min_bytes() {
        INSIDE.set(false);
        return;
    }
    LIVE_BIG.fetch_sub(size as i64, Ordering::Relaxed);
    let mut book = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(book) = book.as_mut()
        && let Some((key, sz)) = book.big.remove(&(ptr as usize))
        && let Some(s) = book.sites.get_mut(&key)
    {
        s.live -= sz as i64;
        s.count -= 1;
    }
    INSIDE.set(false);
}

unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        note_alloc(p, layout.size());
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        note_alloc(p, layout.size());
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note_free(ptr, layout.size());
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, size) };
        if !p.is_null() {
            note_free(ptr, layout.size());
            note_alloc(p, size);
        }
        p
    }
}

/// Live heap bytes, all and from big allocations.
pub fn live() -> (i64, i64) {
    (LIVE.load(Ordering::Relaxed), LIVE_BIG.load(Ordering::Relaxed))
}

/// Prints the `top` call sites by live bytes. `label` names the moment.
pub fn report(label: &str, top: usize) {
    INSIDE.set(true);
    let mut rows: Vec<([usize; FRAMES], usize, i64, i64, i64)> = {
        let book = BOOK.lock().unwrap_or_else(|e| e.into_inner());
        book.as_ref().map_or_else(Vec::new, |b| b.sites.values().map(|s| (s.ips, s.frames, s.live, s.count, s.peak)).collect())
    };
    // Merge sites that resolve to the same first frame in our own code.
    let mut merged: HashMap<String, (i64, i64, i64, String)> = HashMap::new();
    for (ips, frames, live, count, peak) in rows.drain(..) {
        let mut ours = Vec::new();
        for &ip in &ips[..frames] {
            backtrace::resolve(ip as *mut std::ffi::c_void, |sym| {
                let name = sym.name().map(|n| format!("{n:#}")).unwrap_or_default();
                if (name.contains("wts_") || name.contains("ots::")) && ours.len() < 4 {
                    let at = match (sym.filename(), sym.lineno()) {
                        (Some(f), Some(l)) => format!("{}:{l}", f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                        _ => String::new(),
                    };
                    ours.push(format!("{name} {at}"));
                }
            });
        }
        let key = ours.first().cloned().unwrap_or_else(|| "<no frame of ours>".into());
        let e = merged.entry(key).or_insert((0, 0, 0, ours[1.min(ours.len())..].join(" <- ")));
        e.0 += live;
        e.1 += count;
        e.2 += peak;
    }
    let mut v: Vec<_> = merged.into_iter().collect();
    v.sort_by_key(|(_, (live, ..))| -live);
    let (all, big) = live();
    let mib = |b: i64| b as f64 / 1048576.0;
    println!("mem-sites {label}: heap live {:.0} MiB, in allocations of {} KiB or more {:.0} MiB", mib(all), min_bytes() / 1024, mib(big));
    for (k, (live, count, peak, rest)) in v.into_iter().take(top) {
        println!("  {:8.1} MiB live in {count:6} (peak sum {:8.1})  {k}  <- {rest}", mib(live), mib(peak));
    }
    INSIDE.set(false);
}

static NEXT_FULL: AtomicI64 = AtomicI64::new(60);

/// Called on each 5 s log line: the live heap every time, the site table every 60 s.
pub fn tick(time_s: f64) {
    let (all, big) = live();
    let (_, private) = crate::fly::play::start::memory_bytes();
    let mib = |b: i64| b as f64 / 1048576.0;
    println!("  mem-sites t {time_s:5.1} s private {:.0} MiB = heap live {:.0} MiB (big {:.0}) + not heap {:.0} MiB", mib(private as i64), mib(all), mib(big), mib(private as i64 - all));
    if time_s as i64 >= NEXT_FULL.load(Ordering::Relaxed) {
        NEXT_FULL.fetch_add(60, Ordering::Relaxed);
        report(&format!("t {time_s:.0} s"), 20);
    }
}
