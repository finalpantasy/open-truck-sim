//! Per-thread CPU accounting: which thread does the frame's work.
//!
//! Off by default; [`begin`] turns it on. While on, every [`crate::zone!`],
//! [`crate::span!`], job (by its name) and [`section`] adds its own time
//! (children taken out) to a table owned by the thread it ran on: wall time
//! and CPU time (the thread's cycle counter, so a zone that waits for the GPU
//! or sleeps shows wall time without CPU time). [`report`] reads the operating
//! system's per-thread CPU time for every thread of the process, also the ones
//! with no zones (driver threads, audio), and prints per thread: busy %, share
//! of the process's CPU time, and its top zones.
//!
//! Cost while off: one relaxed atomic load per zone. While on: two cycle
//! counter reads and one uncontended lock per zone, no allocation after a
//! thread's first zone.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

static ON: AtomicBool = AtomicBool::new(false);
static FRAMES: AtomicU64 = AtomicU64::new(0);

const MAX_ZONES: usize = 256;
const MAX_DEPTH: usize = 32;
/// Zones with a CPU-time histogram when the cost report is on (`cost.rs`), and its buckets.
pub(crate) const HIST_ZONES: usize = 128;
pub(crate) const HIST_BUCKETS: usize = 1056;
static COST: AtomicBool = AtomicBool::new(false);

/// Makes the next [`begin`] also keep a CPU-time histogram per zone (`cost.rs`).
pub(crate) fn set_cost(on: bool) {
    COST.store(on, Ordering::Relaxed);
}

/// Bucket of a cycle count: 32 steps per doubling, so a bucket is at most 3% wide.
#[inline]
pub(crate) fn bucket(c: u64) -> usize {
    if c < 32 {
        return c as usize;
    }
    let e = 63 - c.leading_zeros() as usize;
    if e >= 41 {
        return HIST_BUCKETS - 1;
    }
    (e - 4) * 32 + ((c >> (e - 5)) & 31) as usize
}

/// Lower edge of a bucket, in cycles.
pub(crate) fn bucket_low(i: usize) -> u64 {
    if i < 32 {
        return i as u64;
    }
    let (e, m) = (i / 32 + 4, (i % 32) as u64);
    (32 + m) << (e - 5)
}

#[derive(Clone, Copy, Default)]
struct Zone {
    name: &'static str,
    wall_ns: u64,
    cycles: u64,
    calls: u64,
    /// Longest single call, children included.
    worst_ns: u64,
}

#[derive(Clone, Copy, Default)]
struct Open {
    zone: usize,
    wall0: u64,
    cycles0: u64,
    child_wall: u64,
    child_cycles: u64,
    section: bool,
}

struct Table {
    thread_id: u32,
    zones: Vec<Zone>,
    stack: [Open; MAX_DEPTH],
    depth: usize,
    /// HIST_ZONES x HIST_BUCKETS counts of own CPU cycles per call; empty unless the cost report is on.
    hist: Vec<u32>,
}

impl Table {
    fn slot(&mut self, name: &'static str) -> usize {
        // Names are literals: the same pointer nearly every time.
        if let Some(i) = self.zones.iter().position(|z| std::ptr::eq(z.name.as_ptr(), name.as_ptr()) && z.name.len() == name.len()) {
            return i;
        }
        if let Some(i) = self.zones.iter().position(|z| z.name == name) {
            return i;
        }
        if self.zones.len() == MAX_ZONES {
            return MAX_ZONES - 1;
        }
        self.zones.push(Zone { name, ..Zone::default() });
        self.zones.len() - 1
    }

    fn open(&mut self, name: &'static str, section: bool) -> bool {
        if self.depth == MAX_DEPTH {
            return false;
        }
        let zone = self.slot(name);
        self.stack[self.depth] = Open { zone, wall0: now_ns(), cycles0: os::thread_cycles(), child_wall: 0, child_cycles: 0, section };
        self.depth += 1;
        true
    }

    fn close(&mut self) {
        if self.depth == 0 {
            return;
        }
        self.depth -= 1;
        let o = self.stack[self.depth];
        let wall = now_ns().saturating_sub(o.wall0);
        let cycles = os::thread_cycles().saturating_sub(o.cycles0);
        let z = &mut self.zones[o.zone];
        z.wall_ns += wall.saturating_sub(o.child_wall);
        z.cycles += cycles.saturating_sub(o.child_cycles);
        z.calls += 1;
        z.worst_ns = z.worst_ns.max(wall);
        if !self.hist.is_empty() && o.zone < HIST_ZONES {
            self.hist[o.zone * HIST_BUCKETS + bucket(cycles.saturating_sub(o.child_cycles))] += 1;
        }
        if self.depth > 0 {
            let p = &mut self.stack[self.depth - 1];
            p.child_wall += wall;
            p.child_cycles += cycles;
        }
    }
}

static TABLES: Mutex<Vec<Arc<Mutex<Table>>>> = Mutex::new(Vec::new());

thread_local! {
    static TABLE: RefCell<Option<Arc<Mutex<Table>>>> = const { RefCell::new(None) };
}

fn with_table<R>(f: impl FnOnce(&mut Table) -> R) -> Option<R> {
    TABLE
        .try_with(|t| {
            let mut t = t.borrow_mut();
            let table = t.get_or_insert_with(|| {
                let table = Arc::new(Mutex::new(Table { thread_id: os::thread_id(), zones: Vec::with_capacity(MAX_ZONES), stack: [Open::default(); MAX_DEPTH], depth: 0, hist: if COST.load(Ordering::Relaxed) { vec![0; HIST_ZONES * HIST_BUCKETS] } else { Vec::new() } }));
                TABLES.lock().unwrap_or_else(|e| e.into_inner()).push(table.clone());
                table
            });
            let mut g = table.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut g)
        })
        .ok()
}

fn now_ns() -> u64 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// CPU cycles the calling thread has run so far, and the machine's cycle counter now: for
/// callers that time their own steps (cycles run over cycles passed = share of the time the
/// thread was on a core). Works whether the accounting is on or off.
#[inline]
pub fn cycles() -> (u64, u64) {
    (os::thread_cycles(), os::tsc())
}

/// Whether the accounting is on.
#[inline]
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// A zone on the calling thread, open until dropped.
pub struct Scope(bool);

impl Scope {
    #[inline]
    pub fn new(name: &'static str) -> Scope {
        if !on() {
            return Scope(false);
        }
        Scope(with_table(|t| t.open(name, false)).unwrap_or(false))
    }
}

impl Drop for Scope {
    #[inline]
    fn drop(&mut self) {
        if self.0 {
            with_table(|t| {
                // A section opened inside this scope ends with it.
                while t.depth > 0 && t.stack[t.depth - 1].section {
                    t.close();
                }
                t.close();
            });
        }
    }
}

/// Starts a part of a long function on the calling thread and ends the part
/// before it: for a frame loop whose steps are not blocks. Zones opened inside
/// count as its children. [`section_end`] (or [`frame`]) ends the last one.
#[inline]
pub fn section(name: &'static str) {
    if on() {
        with_table(|t| {
            if t.depth > 0 && t.stack[t.depth - 1].section {
                t.close();
            }
            t.open(name, true);
        });
    }
}

/// Ends the open [`section`], if any.
#[inline]
pub fn section_end() {
    if on() {
        with_table(|t| {
            if t.depth > 0 && t.stack[t.depth - 1].section {
                t.close();
            }
        });
    }
}

/// Counts a frame and ends the frame thread's open section.
#[inline]
pub fn frame() {
    if on() {
        section_end();
        FRAMES.fetch_add(1, Ordering::Relaxed);
    }
}

struct Start {
    wall: Instant,
    tsc: u64,
    threads: Vec<os::ThreadTime>,
    main_thread: u32,
}

static START: Mutex<Option<Start>> = Mutex::new(None);

/// Turns the accounting on and starts the measured window: zone tables are
/// emptied and every thread's CPU time so far is set aside. The calling thread
/// is taken as the frame (main) thread.
pub fn begin() {
    for t in TABLES.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let mut t = t.lock().unwrap_or_else(|e| e.into_inner());
        for z in &mut t.zones {
            (z.wall_ns, z.cycles, z.calls, z.worst_ns) = (0, 0, 0, 0);
        }
        if COST.load(Ordering::Relaxed) && t.hist.is_empty() {
            t.hist = vec![0; HIST_ZONES * HIST_BUCKETS];
        }
        t.hist.fill(0);
    }
    FRAMES.store(0, Ordering::Relaxed);
    *START.lock().unwrap_or_else(|e| e.into_inner()) = Some(Start { wall: Instant::now(), tsc: os::tsc(), threads: os::thread_times(), main_thread: os::thread_id() });
    ON.store(true, Ordering::Relaxed);
}

/// One thread's line of the report.
#[derive(Debug, Clone)]
pub struct ThreadRow {
    pub name: String,
    pub thread_id: u32,
    /// CPU seconds inside the window.
    pub cpu_s: f64,
    /// Of those, seconds in the kernel.
    pub kernel_s: f64,
    /// (zone, own CPU ms per frame, own wall ms per frame, calls per frame, longest call in ms with children), by CPU time.
    pub zones: Vec<(&'static str, f64, f64, f64, f64)>,
}

/// One zone on one thread: totals and the histogram of own CPU cycles per call.
#[derive(Debug, Clone)]
pub struct ZoneHist {
    pub name: &'static str,
    pub thread_id: u32,
    pub calls: u64,
    pub cycles: u64,
    pub buckets: Vec<u32>,
}

/// The measured window.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub wall_s: f64,
    pub frames: u64,
    pub cores: usize,
    pub main_thread: u32,
    /// By CPU time, largest first.
    pub threads: Vec<ThreadRow>,
    /// The machine cycle counter rate the cycle counts convert with.
    pub cycles_per_s: f64,
    /// The main thread's mean core clock over the window in GHz (its cycle count over its CPU time).
    pub main_ghz: f64,
    /// Per zone and thread, with a histogram of own CPU cycles per call; empty unless the cost report was on.
    pub hists: Vec<ZoneHist>,
}

impl Report {
    pub fn cpu_s(&self) -> f64 {
        self.threads.iter().map(|t| t.cpu_s).sum()
    }

    pub fn main(&self) -> Option<&ThreadRow> {
        self.threads.iter().find(|t| t.thread_id == self.main_thread)
    }

    /// Main thread's share of the process's CPU time, 0..1.
    pub fn main_share(&self) -> f64 {
        self.main().map_or(0.0, |m| m.cpu_s / self.cpu_s().max(1e-9))
    }

    /// The text table: `top` zones per thread, every zone of the main thread.
    pub fn table(&self, top: usize) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        let cpu = self.cpu_s();
        let frames = self.frames.max(1) as f64;
        let _ = writeln!(s, "thread report: {:.1} s, {} frames ({:.2} ms mean), {} logical cores", self.wall_s, self.frames, self.wall_s * 1e3 / frames, self.cores);
        if self.frames == 0 {
            let _ = writeln!(s, "  no frames in this window: every \"per frame\" number below is the total for the window, in ms");
        }
        let _ = writeln!(s, "  process CPU {:.2} s = {:.2} cores busy on average ({:.1}% of the machine), {:.2} ms CPU per frame", cpu, cpu / self.wall_s, 100.0 * cpu / self.wall_s / self.cores as f64, cpu * 1e3 / frames);
        let _ = writeln!(s, "  main thread: {:.1}% busy, {:.1}% of the process's CPU time", 100.0 * self.main().map_or(0.0, |m| m.cpu_s) / self.wall_s, 100.0 * self.main_share());
        let over = |pct: f64| self.threads.iter().filter(|t| t.cpu_s / self.wall_s * 100.0 >= pct).count();
        let _ = writeln!(s, "  threads over 50% busy: {}; over 10%: {}; over 1%: {}; threads seen: {}", over(50.0), over(10.0), over(1.0), self.threads.len());
        let _ = writeln!(s, "  {:<22} {:>7} {:>7} {:>7} {:>9}  top zones (own CPU ms per frame)", "thread", "busy %", "share %", "kernel %", "ms/frame");
        let mut rest = (0usize, 0.0f64);
        for t in &self.threads {
            if t.cpu_s / self.wall_s < 0.002 && t.thread_id != self.main_thread {
                rest = (rest.0 + 1, rest.1 + t.cpu_s);
                continue;
            }
            let mut zones = String::new();
            for (name, cpu_ms, _, _, _) in t.zones.iter().take(top) {
                let _ = write!(zones, "{name} {cpu_ms:.3}; ");
            }
            let name = if t.thread_id == self.main_thread { format!("{} (main)", t.name) } else { t.name.clone() };
            let _ = writeln!(s, "  {:<22} {:>7.1} {:>7.1} {:>7.0} {:>9.3}  {}", name, 100.0 * t.cpu_s / self.wall_s, 100.0 * t.cpu_s / cpu.max(1e-9), 100.0 * t.kernel_s / t.cpu_s.max(1e-9), t.cpu_s * 1e3 / frames, zones.trim_end_matches("; "));
        }
        let _ = writeln!(s, "  {:<22} {:>7.1} {:>7.1}  ({} threads under 0.2% each)", "the rest", 100.0 * rest.1 / self.wall_s, 100.0 * rest.1 / cpu.max(1e-9), rest.0);
        if let Some(m) = self.main() {
            let _ = writeln!(s, "main thread by zone (own time, children taken out):");
            let _ = writeln!(s, "  {:<44} {:>10} {:>10} {:>10} {:>14}", "zone", "CPU ms/fr", "wall ms/fr", "calls/fr", "worst call ms");
            let (mut c, mut w) = (0.0, 0.0);
            for (name, cpu_ms, wall_ms, calls, worst) in &m.zones {
                let _ = writeln!(s, "  {:<44} {:>10.3} {:>10.3} {:>10.2} {:>14.3}", name, cpu_ms, wall_ms, calls, worst);
                c += cpu_ms;
                w += wall_ms;
            }
            let _ = writeln!(s, "  {:<44} {:>10.3} {:>10.3}", "in zones", c, w);
            let _ = writeln!(s, "  {:<44} {:>10.3} {:>10.3}", "outside any zone", (m.cpu_s * 1e3 / frames - c).max(0.0), (self.wall_s * 1e3 / frames - w).max(0.0));
        }
        // Every other thread, summed by zone. Wall far above CPU means the zone waits (for a file,
        // a lock or another job) instead of working.
        let mut all: std::collections::BTreeMap<&str, (f64, f64, f64, f64)> = std::collections::BTreeMap::new();
        for t in self.threads.iter().filter(|t| t.thread_id != self.main_thread) {
            for (name, cpu_ms, wall_ms, calls, worst) in &t.zones {
                let e = all.entry(name).or_default();
                e.0 += cpu_ms;
                e.1 += wall_ms;
                e.2 += calls;
                e.3 = e.3.max(*worst);
            }
        }
        if !all.is_empty() {
            let mut rows: Vec<_> = all.into_iter().collect();
            rows.sort_by(|a, b| b.1.1.total_cmp(&a.1.1));
            let _ = writeln!(s, "other threads by zone, summed (own time):");
            let _ = writeln!(s, "  {:<44} {:>10} {:>10} {:>10} {:>14}", "zone", "CPU ms/fr", "wall ms/fr", "calls/fr", "worst call ms");
            for (name, (cpu_ms, wall_ms, calls, worst)) in rows.into_iter().take(top.max(12)) {
                let _ = writeln!(s, "  {:<44} {:>10.3} {:>10.3} {:>10.2} {:>14.3}", name, cpu_ms, wall_ms, calls, worst);
            }
        }
        s
    }
}

/// Ends the window opened by [`begin`] and turns the accounting off.
pub fn report() -> Report {
    let Some(start) = START.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return Report::default();
    };
    ON.store(false, Ordering::Relaxed);
    let wall_s = start.wall.elapsed().as_secs_f64().max(1e-9);
    let cycles_per_s = os::tsc().wrapping_sub(start.tsc) as f64 / wall_s;
    let frames = FRAMES.load(Ordering::Relaxed);
    let per_frame = 1.0 / frames.max(1) as f64;
    let main_ghz = os::thread_times().into_iter().find(|t| t.id == start.main_thread).zip(start.threads.iter().find(|t| t.id == start.main_thread)).map_or(0.0, |(n, b)| (n.cycles.saturating_sub(b.cycles)) as f64 / (n.kernel_s + n.user_s - b.kernel_s - b.user_s).max(1e-9) / 1e9);
    let tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    let mut threads: Vec<ThreadRow> = os::thread_times()
        .into_iter()
        .map(|now| {
            let before = start.threads.iter().find(|t| t.id == now.id);
            let cycles = now.cycles.saturating_sub(before.map_or(0, |b| b.cycles));
            let kernel = now.kernel_s - before.map_or(0.0, |b| b.kernel_s);
            let user = now.user_s - before.map_or(0.0, |b| b.user_s);
            // Cycle time is exact; the kernel/user split comes from the coarser tick counts.
            let cpu_s = if cycles_per_s > 0.0 && now.cycles > 0 { cycles as f64 / cycles_per_s } else { kernel + user };
            let mut zones: Vec<(&'static str, f64, f64, f64, f64)> = tables
                .iter()
                .filter_map(|t| {
                    let t = t.lock().unwrap_or_else(|e| e.into_inner());
                    (t.thread_id == now.id).then(|| t.zones.iter().filter(|z| z.calls > 0).map(|z| (z.name, z.cycles as f64 / cycles_per_s * 1e3 * per_frame, z.wall_ns as f64 * 1e-6 * per_frame, z.calls as f64 * per_frame, z.worst_ns as f64 * 1e-6)).collect::<Vec<_>>())
                })
                .flatten()
                .collect();
            zones.sort_by(|a, b| b.1.total_cmp(&a.1));
            ThreadRow { name: if now.name.is_empty() { format!("tid {}", now.id) } else { now.name }, thread_id: now.id, cpu_s, kernel_s: cpu_s * kernel / (kernel + user).max(1e-9), zones }
        })
        .collect();
    threads.sort_by(|a, b| b.cpu_s.total_cmp(&a.cpu_s));
    let mut hists = Vec::new();
    for t in tables.iter() {
        let t = t.lock().unwrap_or_else(|e| e.into_inner());
        if t.hist.is_empty() {
            continue;
        }
        for (i, z) in t.zones.iter().enumerate().take(HIST_ZONES).filter(|(_, z)| z.calls > 0) {
            hists.push(ZoneHist { name: z.name, thread_id: t.thread_id, calls: z.calls, cycles: z.cycles, buckets: t.hist[i * HIST_BUCKETS..(i + 1) * HIST_BUCKETS].to_vec() });
        }
    }
    Report { wall_s, frames, cores: std::thread::available_parallelism().map_or(1, |n| n.get()), main_thread: start.main_thread, threads, cycles_per_s, main_ghz, hists }
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;

    pub struct ThreadTime {
        pub id: u32,
        pub name: String,
        pub cycles: u64,
        pub kernel_s: f64,
        pub user_s: f64,
    }

    #[repr(C)]
    struct ThreadEntry {
        size: u32,
        usage: u32,
        thread_id: u32,
        owner: u32,
        base_pri: i32,
        delta_pri: i32,
        flags: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn GetCurrentThreadId() -> u32;
        fn GetCurrentProcessId() -> u32;
        fn QueryThreadCycleTime(thread: *mut c_void, cycles: *mut u64) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> *mut c_void;
        fn Thread32First(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn Thread32Next(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn OpenThread(access: u32, inherit: i32, id: u32) -> *mut c_void;
        fn GetThreadTimes(thread: *mut c_void, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn GetThreadDescription(thread: *mut c_void, name: *mut *mut u16) -> i32;
        fn LocalFree(p: *mut c_void) -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
    }

    pub fn thread_id() -> u32 {
        // SAFETY: no arguments, cannot fail.
        unsafe { GetCurrentThreadId() }
    }

    #[inline]
    pub fn thread_cycles() -> u64 {
        let mut c = 0u64;
        // SAFETY: the pseudo handle of the calling thread and a valid out pointer.
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut c) };
        c
    }

    /// User plus kernel CPU seconds of the calling thread, so a test can burn a fixed amount of CPU
    /// instead of a fixed wall time (on a loaded PC a wall-time burn gets little CPU).
    #[cfg(test)]
    pub fn thread_cpu_s() -> f64 {
        let (mut c, mut x, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
        // SAFETY: the pseudo handle of the calling thread and valid out pointers.
        unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut x, &mut k, &mut u) };
        (k + u) as f64 * 1e-7
    }

    pub fn tsc() -> u64 {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: rdtsc is always available on x86-64.
        unsafe {
            core::arch::x86_64::_rdtsc()
        }
        #[cfg(not(target_arch = "x86_64"))]
        0
    }

    /// CPU time so far of every thread of this process.
    pub fn thread_times() -> Vec<ThreadTime> {
        let mut out = Vec::new();
        // SAFETY: plain Win32 calls with valid pointers; every handle opened here is closed.
        unsafe {
            let pid = GetCurrentProcessId();
            let snap = CreateToolhelp32Snapshot(4, 0); // TH32CS_SNAPTHREAD
            if snap.is_null() || snap as isize == -1 {
                return out;
            }
            let mut e = ThreadEntry { size: size_of::<ThreadEntry>() as u32, usage: 0, thread_id: 0, owner: 0, base_pri: 0, delta_pri: 0, flags: 0 };
            let mut more = Thread32First(snap, &mut e);
            while more != 0 {
                if e.owner == pid {
                    let h = OpenThread(0x0800, 0, e.thread_id); // THREAD_QUERY_LIMITED_INFORMATION
                    if !h.is_null() {
                        let (mut c, mut x, mut k, mut u, mut cycles) = (0u64, 0u64, 0u64, 0u64, 0u64);
                        GetThreadTimes(h, &mut c, &mut x, &mut k, &mut u);
                        QueryThreadCycleTime(h, &mut cycles);
                        let mut name = String::new();
                        let mut p: *mut u16 = std::ptr::null_mut();
                        if GetThreadDescription(h, &mut p) >= 0 && !p.is_null() {
                            let mut n = 0;
                            while *p.add(n) != 0 {
                                n += 1;
                            }
                            name = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                            LocalFree(p.cast());
                        }
                        out.push(ThreadTime { id: e.thread_id, name, cycles, kernel_s: k as f64 * 1e-7, user_s: u as f64 * 1e-7 });
                        CloseHandle(h);
                    }
                }
                more = Thread32Next(snap, &mut e);
            }
            CloseHandle(snap);
        }
        out
    }
}

#[cfg(not(windows))]
mod os {
    pub struct ThreadTime {
        pub id: u32,
        pub name: String,
        pub cycles: u64,
        pub kernel_s: f64,
        pub user_s: f64,
    }

    pub fn thread_id() -> u32 {
        0
    }

    pub fn thread_cycles() -> u64 {
        0
    }

    #[cfg(test)]
    pub fn thread_cpu_s() -> f64 {
        0.0
    }

    pub fn tsc() -> u64 {
        0
    }

    pub fn thread_times() -> Vec<ThreadTime> {
        Vec::new()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) static LOCK: Mutex<()> = Mutex::new(()); // the tests share the global window

    #[test]
    fn zones_split_own_time_and_threads_are_seen() {
        let _l = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        begin();
        let (burnt_tx, burnt_rx) = std::sync::mpsc::channel::<()>();
        let (read_tx, read_rx) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::Builder::new()
            .name("report-test".into())
            .spawn(move || {
                let z = Scope::new("burn");
                // Burn 60 ms of this thread's CPU, not 60 ms of wall time: under load a wall-time
                // burn got too little CPU and the `cpu_s > 0.03` check failed (2 of 3 runs on main).
                let t = Instant::now();
                let cpu0 = super::os::thread_cpu_s();
                let mut x = 0u64;
                while if cfg!(windows) {
                    super::os::thread_cpu_s() - cpu0 < 0.06 && t.elapsed().as_secs() < 10
                } else {
                    t.elapsed().as_millis() < 60
                } {
                    x = x.wrapping_mul(31).wrapping_add(1);
                }
                std::hint::black_box(x);
                drop(z);
                // Handshake, not sleeps: a CPU-time burn can outlast the main thread's sleeps on a
                // loaded PC, and the report then missed the thread (batch-2 run). The thread stays
                // alive until the report has read it.
                let _ = burnt_tx.send(());
                let _ = read_rx.recv();
            })
            .unwrap();
        {
            let _outer = Scope::new("outer");
            section("a");
            std::thread::sleep(std::time::Duration::from_millis(30));
            section("b");
            {
                let _inner = Scope::new("inner");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        frame();
        let _ = burnt_rx.recv();
        let r = report();
        let _ = read_tx.send(());
        let _ = worker.join();
        if !cfg!(windows) {
            return;
        }
        let main = r.main().expect("the calling thread");
        let wall = |n: &str| main.zones.iter().find(|z| z.0 == n).map_or(-1.0, |z| z.2);
        // A sleep lasts at least its length but can overshoot by any amount on a loaded PC, so check
        // lower bounds and the own-time split (a parent's own time excludes its children), not
        // a tolerance around the nominal length.
        let (a, inner, b, outer) = (wall("a"), wall("inner"), wall("b"), wall("outer"));
        assert!(a >= 25.0, "a {a}");
        assert!(inner >= 15.0, "inner {inner}");
        assert!(b >= 0.0 && b < inner, "b {b} inner {inner}");
        assert!(outer >= 0.0 && outer < a, "outer {outer} a {a}");
        // Sleeping costs no CPU time.
        assert!(main.zones.iter().all(|z| z.1 < 10.0));
        let t = r.threads.iter().find(|t| t.name == "report-test").expect("the named thread");
        assert!(t.cpu_s > 0.03 && t.cpu_s < 1.0, "cpu {}", t.cpu_s);
        assert!(t.zones.iter().any(|z| z.0 == "burn" && z.1 > 30.0));
        assert!(r.table(3).contains("report-test"));
    }
}
