//! Per-frame and per-tick functions of wts-app under a counting global allocator: after one
//! warm-up call, a loop of calls must not allocate (docs/goal.md, performance rule 5).
//! The counter is per thread, so tests running in parallel do not see each other.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = COUNT.try_with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let _ = COUNT.try_with(|c| c.set(c.get() + 1));
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Allocations (and reallocations) `f` made on this thread.
pub(crate) fn allocs(f: impl FnOnce()) -> u64 {
    let before = COUNT.with(Cell::get);
    f();
    COUNT.with(Cell::get) - before
}


#[test]
fn counter_sees_an_allocation() {
    assert!(allocs(|| drop(std::hint::black_box(vec![1u8; 64]))) >= 1);
}

// truck_lights: checked inside truck_lights::tests (its state is one global; a parallel test here
// broke the flash test there).

#[test]
fn spikes_frame_allocates_nothing() {
    use crate::spikes as sp;
    sp::start();
    let one = || {
        sp::section("play: step");
        {
            crate::part!("inner");
            std::hint::black_box(1);
        }
        sp::gpu(1.0);
        sp::section("play: render");
    };
    one();
    sp::frame(0, 0.0, 10.0, true);
    let n = allocs(|| {
        for i in 1..3000u64 {
            one();
            // Every 7th frame is long: kept in the reserved list.
            sp::frame(i, i as f64 / 60.0, if i % 7 == 0 { 60.0 } else { 16.0 + (i % 5) as f32 }, i % 11 != 0);
        }
    });
    assert_eq!(n, 0, "spikes section/part/frame allocated");
}

#[test]
fn notice_update_and_wrap_allocate_nothing() {
    let mut n = crate::hud_notice::Notices::default();
    n.update(0.016, false);
    let a = allocs(|| {
        for i in 0..2000 {
            n.update(0.016, i % 400 > 200);
        }
        for w in [10usize, 20, 40, 80] {
            let text = "Press E to start the engine, then release the parking brake.";
            let (l, c) = crate::hud_notice::wrap(text, |s| s.len() > w);
            std::hint::black_box((l, c));
        }
    });
    assert_eq!(a, 0, "hud_notice allocated");
}
