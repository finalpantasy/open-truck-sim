//! The recorder must not allocate on the frame thread once it is prewarmed:
//! not on a zone's first insertion, not after `reset`, not at the frame mark.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;
thread_local! { static COUNT: Cell<usize> = const { Cell::new(0) }; }
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        COUNT.with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        COUNT.with(|c| c.set(c.get() + 1));
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        COUNT.with(|c| c.set(c.get() + 1));
        unsafe { System.realloc(p, l, n) }
    }
}
#[global_allocator]
static A: Counting = Counting;

fn count<R>(f: impl FnOnce() -> R) -> (usize, R) {
    let before = COUNT.with(Cell::get);
    let r = f();
    (COUNT.with(Cell::get) - before, r)
}

const NAMES: [&str; 40] = [
    "z00", "z01", "z02", "z03", "z04", "z05", "z06", "z07", "z08", "z09", "z10", "z11", "z12", "z13", "z14", "z15", "z16", "z17", "z18", "z19", "z20", "z21", "z22", "z23", "z24",
    "z25", "z26", "z27", "z28", "z29", "z30", "z31", "z32", "z33", "z34", "z35", "z36", "z37", "z38", "z39",
];

#[test]
fn first_zone_insertion_and_frames_do_not_allocate() {
    wts_trace::prewarm();
    // Warm-up frames with a few zones, then a reset, as the app does after its warm-up.
    for _ in 0..5 {
        wts_trace::record("sim", 1000);
        wts_trace::frame_mark();
    }
    wts_trace::reset();
    // New zones appear mid-run (first insertion), including ones out of name order.
    let (n, ()) = count(|| {
        for f in 0..200 {
            for (i, name) in NAMES.iter().enumerate() {
                if f >= i * 3 {
                    wts_trace::record(name, 500 + f as u64);
                }
            }
            wts_trace::record("sim", 2000);
            wts_trace::frame_mark();
        }
    });
    assert_eq!(n, 0, "recorder allocated {n} times on the frame thread");
    let rep = wts_trace::report();
    assert_eq!(rep.len(), 1 + 41);
    // Output unchanged: a zone first seen at frame 9 has 200 history entries, the first 9 zero.
    let z03 = rep.iter().find(|z| z.name == "z03").expect("z03");
    assert_eq!(z03.frames, 200);
    assert!(rep.windows(2).skip(1).all(|w| w[0].name < w[1].name));
}
