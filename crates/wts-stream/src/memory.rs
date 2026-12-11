//! Free memory, for the budget that follows what the machine has.
//!
//! [`Streamer::set_adaptive_budget`](crate::Streamer::set_adaptive_budget)
//! turns the fixed budget into one that follows free physical RAM. It is off
//! by default.
//!
//! # How it works
//!
//! - A [`MemoryProbe`] thread asks Windows for available physical RAM
//!   (`GlobalMemoryStatusEx`) twice a second and stores it in a
//!   [`MemoryStatus`]. The streamer only reads that number (one atomic load
//!   per frame); it never calls the OS.
//! - Headroom is free RAM minus `reserve_bytes`. On each new reading:
//!   - more headroom than `regrow_margin_bytes`: the budget is what is held
//!     now plus the headroom over the margin (it can grow, and an unused
//!     budget follows free RAM down, which evicts nothing);
//!   - headroom between zero and the margin: the budget freezes at what is
//!     held now, so nothing more is loaded for holding and nothing is evicted;
//!   - no headroom: the budget drops by the missing amount, the farthest
//!     sectors are evicted, and the next two readings are skipped so memory
//!     that is still being freed is not counted twice.
//!
//!   The budget stays between `floor_bytes` and `ceiling_bytes`. After a
//!   shrink free RAM sits at the reserve, inside the frozen band, so the
//!   budget does not grow again until `regrow_margin_bytes` more is free:
//!   no load-evict loop.
//! - With the mode on, a loaded sector that left the unload radius is held
//!   instead of evicted while it is within `hold_radius` of the camera and
//!   the budget has room, so turning back costs no load. Held sectors are the
//!   first to go when anything else needs the memory.
//! - [`MemoryStatus::set_vram_free`] is the hook for the renderer: when a
//!   figure is set, headroom is the smaller of the RAM headroom and free VRAM
//!   minus `vram_reserve_bytes`. Nothing here queries the GPU.
//!
//! # The defaults (gate route, 2026-12-05)
//!
//! - Floor 1.5 GiB: the fixed mode peaks at 1,073 MiB held on the gate route,
//!   and the floor must hold the camera's reach even when the PC is full.
//! - Ceiling 6 GiB: every sector within 12 km of the camera in the densest
//!   area is about 50 sectors, at most 86 MiB each.
//! - Reserve 4 GiB of free RAM for the rest of the PC, regrow margin 512 MiB
//!   (six of the largest packages).
//! - Hold radius 12 km: the `f32` render limit (16 km) less one sector.
//!
//! Measured on the gate route with 140 GiB free (2026-12-05): the budget went
//! to the 6 GiB ceiling, at most 11 sectors were held out of reach, peak held
//! 1,110 MiB against 910 MiB fixed, 0 late, 0 thrash, 57 loads against 62.
//! The shrink path never ran on that PC; the unit test and
//! `tests/no_alloc.rs` drive it with made-up readings.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Settings for the memory-following budget. See the [module docs](self).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdaptiveBudget {
    /// The budget is never under this, bytes.
    pub floor_bytes: u64,
    /// The budget is never over this, bytes.
    pub ceiling_bytes: u64,
    /// Free physical RAM the streamer leaves alone, bytes.
    pub reserve_bytes: u64,
    /// After a shrink the budget grows again only when this much more than the reserve is free, bytes.
    pub regrow_margin_bytes: u64,
    /// Free VRAM the streamer leaves alone when a VRAM figure is given, bytes.
    pub vram_reserve_bytes: u64,
    /// Loaded sectors out of reach are held while within this of the camera, metres.
    pub hold_radius: f64,
}

impl Default for AdaptiveBudget {
    fn default() -> Self {
        AdaptiveBudget { floor_bytes: 3 << 29, ceiling_bytes: 6 << 30, reserve_bytes: 4 << 30, regrow_margin_bytes: 512 << 20, vram_reserve_bytes: 1 << 30, hold_radius: 12_000.0 }
    }
}

const UNKNOWN: u64 = u64::MAX;

#[derive(Debug)]
struct Inner {
    avail: AtomicU64,
    total: AtomicU64,
    lowest: AtomicU64,
    seq: AtomicU64,
    vram_free: AtomicU64,
}

/// The latest memory readings, shared between whoever measures and the streamer.
#[derive(Debug, Clone)]
pub struct MemoryStatus(Arc<Inner>);

impl Default for MemoryStatus {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryStatus {
    /// No readings yet: the adaptive budget stays at the configured fixed
    /// budget (within floor and ceiling) until the first one.
    pub fn new() -> Self {
        MemoryStatus(Arc::new(Inner { avail: AtomicU64::new(0), total: AtomicU64::new(0), lowest: AtomicU64::new(UNKNOWN), seq: AtomicU64::new(0), vram_free: AtomicU64::new(UNKNOWN) }))
    }

    /// Stores a reading of available and total physical RAM, bytes.
    pub fn set_ram(&self, available: u64, total: u64) {
        self.0.avail.store(available, Ordering::Relaxed);
        self.0.total.store(total, Ordering::Relaxed);
        self.0.lowest.fetch_min(available, Ordering::Relaxed);
        self.0.seq.fetch_add(1, Ordering::Release);
    }

    /// The renderer's hook: free VRAM in bytes, or `None` when unknown.
    pub fn set_vram_free(&self, bytes: Option<u64>) {
        self.0.vram_free.store(bytes.map_or(UNKNOWN, |b| b.min(UNKNOWN - 1)), Ordering::Relaxed);
    }

    /// Available physical RAM at the last reading, bytes.
    pub fn available(&self) -> u64 {
        self.0.avail.load(Ordering::Relaxed)
    }

    /// Total physical RAM at the last reading, bytes.
    pub fn total(&self) -> u64 {
        self.0.total.load(Ordering::Relaxed)
    }

    /// The lowest available RAM of all readings; `None` before the first.
    pub fn lowest_available(&self) -> Option<u64> {
        Some(self.0.lowest.load(Ordering::Relaxed)).filter(|&b| b != UNKNOWN)
    }

    pub fn vram_free(&self) -> Option<u64> {
        Some(self.0.vram_free.load(Ordering::Relaxed)).filter(|&b| b != UNKNOWN)
    }

    /// How many RAM readings were stored.
    pub fn readings(&self) -> u64 {
        self.0.seq.load(Ordering::Acquire)
    }
}

/// Available and total physical RAM in bytes, from the OS. `None` where it is not implemented.
#[cfg(windows)]
pub fn physical_memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: MEMORYSTATUSEX is plain integers, so zeroed is a valid value.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `m` is a valid out-pointer with its length set.
    let ok = unsafe { GlobalMemoryStatusEx(&mut m) };
    (ok != 0).then_some((m.ullAvailPhys, m.ullTotalPhys))
}

#[cfg(not(windows))]
pub fn physical_memory() -> Option<(u64, u64)> {
    None
}

/// A small thread that reads physical RAM into a [`MemoryStatus`] at a low
/// rate, so no frame ever asks the OS. Stops when dropped.
#[derive(Debug)]
pub struct MemoryProbe {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MemoryProbe {
    /// The rate the streamer's defaults use: twice a second.
    pub const DEFAULT_PERIOD: Duration = Duration::from_millis(500);

    /// Takes one reading on the calling thread, then one every `period` on its own thread.
    pub fn start(status: &MemoryStatus, period: Duration) -> Self {
        if let Some((avail, total)) = physical_memory() {
            status.set_ram(avail, total);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (status, flag) = (status.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("memory probe".into())
            .spawn(move || {
                while !flag.load(Ordering::Acquire) {
                    std::thread::park_timeout(period);
                    if let Some((avail, total)) = physical_memory() {
                        status.set_ram(avail, total);
                    }
                }
            })
            .expect("the memory probe thread starts");
        MemoryProbe { stop, thread: Some(thread) }
    }
}

impl Drop for MemoryProbe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn probe_reads_real_memory() {
        let status = MemoryStatus::new();
        let _probe = MemoryProbe::start(&status, Duration::from_millis(10));
        assert!(status.readings() >= 1);
        assert!(status.total() > 1 << 30 && status.available() <= status.total());
        assert_eq!(status.vram_free(), None);
        status.set_vram_free(Some(5));
        assert_eq!(status.vram_free(), Some(5));
    }
}
