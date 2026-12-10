//! Path keys are hashed on the frame thread: `path_hash` must not allocate and must equal the
//! hash of the normalized path.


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

use wts_cook::blob::{normalize, path_hash};

fn corpus() -> Vec<String> {
    let mut v: Vec<String> = ["", "/", "\\\\", "  /Def/World\\Sector.DEF ", "model/Truck.PMD", "//a//b", "\t\\x\n", "/ÄÖ/ü.tobj", "/play/cab/x#bone3"].iter().map(|s| s.to_string()).collect();
    v.push(format!("/{}", "Ab/".repeat(200))); // over the stack buffer: heap fallback
    v.push("x".repeat(511));
    v.push("x".repeat(512));
    v.push(format!("/{}", "y".repeat(510)));
    v.push(format!("/{}", "y".repeat(511)));
    v
}

#[test]
fn same_hash_as_the_normalized_string() {
    for p in corpus() {
        assert_eq!(path_hash(&p), xxhash_rust::xxh3::xxh3_64(normalize(&p).as_bytes()), "{p:?}");
    }
}

#[test]
fn path_hash_does_not_allocate() {
    let paths = corpus();
    let mut sink = 0u64;
    let (n, ()) = count(|| {
        for p in paths.iter().filter(|p| p.len() < 500) {
            sink ^= path_hash(p);
        }
    });
    assert!(sink != 1);
    assert_eq!(n, 0, "path_hash allocated {n} times");
}

fn count<R>(f: impl FnOnce() -> R) -> (usize, R) {
    let before = COUNT.with(Cell::get);
    let r = f();
    (COUNT.with(Cell::get) - before, r)
}
