//! `Truck::tick` (truck plus loaded trailer) makes no heap allocation after warm-up. Skips when the game
//! install is missing.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

#[path = "../examples/sim_bench/scene.rs"]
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

#[test]
fn tick_does_not_allocate() {
    let Ok(mut truck) = scene::build() else {
        eprintln!("no game install: skipped");
        return;
    };
    let mut world = scene::strip();
    let mut state = truck.tick(Default::default(), &scene::view(&mut world, scene::START));
    let mut worst = 0;
    for i in 0..6000 {
        let view = scene::view(&mut world, state.position);
        let c = scene::input(i, state.speed);
        let a0 = ALLOCATIONS.with(Cell::get);
        state = truck.tick(c, &view);
        let n = ALLOCATIONS.with(Cell::get) - a0;
        if i >= 600 {
            worst = worst.max(n);
        }
    }
    assert_eq!(worst, 0, "heap allocations in one tick after warm-up (worst tick)");
}
