//! The free-range bookkeeping of the GPU arrays must not touch the heap while chunks stream in and
//! out: fragmenting an array into many holes and filling them again allocates nothing after `new`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

use wts_render::chunks::Ranges;

struct Counting;
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static COUNT_THIS_THREAD: Cell<bool> = const { Cell::new(false) };
}
fn count() {
    if COUNT_THIS_THREAD.try_with(Cell::get).unwrap_or(false) {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn fragmenting_and_refilling_an_array_allocates_nothing() {
    let mut r = Ranges::new(1 << 20);
    COUNT_THIS_THREAD.with(|c| c.set(true));
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    let mut held = [0u32; 300];
    let mut refilled = [0u32; 150];
    for _ in 0..4 {
        for h in held.iter_mut() {
            *h = r.alloc(16).unwrap();
        }
        // Every other block back: 150 holes.
        for h in held.iter().step_by(2) {
            r.free(*h, 16);
        }
        for s in refilled.iter_mut() {
            *s = r.alloc(16).unwrap();
        }
        for s in refilled.iter().chain(held.iter().skip(1).step_by(2)) {
            r.free(*s, 16);
        }
    }
    let n = ALLOCATIONS.load(Ordering::Relaxed) - before;
    COUNT_THIS_THREAD.with(|c| c.set(false));
    assert_eq!(n, 0, "{n} allocations");
}
