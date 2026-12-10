//! Release micro-benchmark of one fixed simulation tick (`Truck::tick`, truck plus loaded 53 ft trailer, flat strip).
//!
//! ```text
//! cargo run --release -p wts-drive --example sim_bench -- [--ticks 100000] [--runs 5]
//! ```
//!
//! Prints ns/tick per run, the median and spread, the heap allocations inside `tick` and the final-state hash
//! (it must not change between speedups: the sim is deterministic).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Instant;

use wts_drive::TruckState;

mod scene;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocations() -> u64 {
    ALLOCATIONS.with(Cell::get)
}

fn arg(name: &str, default: u64) -> u64 {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// One run: 600 untimed warm-up ticks, then `ticks` timed. Returns (ns/tick, allocations in timed ticks, hash).
fn run(ticks: u64) -> (f64, u64, u64) {
    let mut truck = scene::build().expect("truck");
    let mut world = scene::strip();
    let mut state: TruckState = truck.tick(Default::default(), &scene::view(&mut world, scene::START));
    for i in 0..600 {
        let view = scene::view(&mut world, state.position);
        state = truck.tick(scene::input(i, state.speed), &view);
    }
    let mut allocs = 0;
    let mut spent = std::time::Duration::ZERO;
    let mut hash = 0u64;
    for i in 600..600 + ticks {
        let view = scene::view(&mut world, state.position);
        let c = scene::input(i, state.speed);
        let a0 = allocations();
        let t0 = Instant::now();
        state = truck.tick(c, &view);
        spent += t0.elapsed();
        allocs += allocations() - a0;
        if i % 1000 == 0 {
            hash = state.hash_into(hash);
        }
    }
    hash = state.hash_into(hash);
    if let Some(t) = truck.trailer_state() {
        hash = t.hash_into(hash);
    }
    (spent.as_nanos() as f64 / ticks as f64, allocs, hash)
}

fn main() {
    let ticks = arg("--ticks", 100_000);
    let runs = arg("--runs", 5) as usize;
    let mut ns = Vec::new();
    let mut last = (0, 0);
    for r in 0..runs {
        let (n, allocs, hash) = run(ticks);
        println!("run {r}: {n:.0} ns/tick, {allocs} allocations, hash {hash:016x}");
        if r > 0 && hash != last.1 {
            println!("HASH CHANGED between runs");
            std::process::exit(1);
        }
        last = (allocs, hash);
        ns.push(n);
    }
    ns.sort_by(f64::total_cmp);
    println!("median {:.0} ns/tick (min {:.0}, max {:.0}); allocations in {ticks} timed ticks: {}; final hash {:016x}", ns[ns.len() / 2], ns[0], ns[ns.len() - 1], last.0, last.1);
}
