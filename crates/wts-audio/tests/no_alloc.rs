//! Counts heap calls: none in the mixer's render call, none in the game
//! thread's per-frame calls.
//!
//! The whole file is one test on one thread, with an allocator that counts
//! that thread's allocations, reallocations and frees.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use wts_audio::mixer::{self, Config, Listener, MAX_VOICES, Sound, Spatial, VoiceParams};

thread_local! {
    static HEAP_CALLS: Cell<u64> = const { Cell::new(0) };
}

struct Counting;

fn count() {
    // `try_with`: the allocator also runs while a thread is being torn down.
    let _ = HEAP_CALLS.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: every call goes straight to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn heap_calls() -> u64 {
    HEAP_CALLS.with(Cell::get)
}

#[test]
fn nothing_touches_the_heap_after_setup() {
    // Setup: this may allocate.
    let (mut h, mut m) = mixer::new(Config { rate: 48_000, queue: 4096, ceiling: 0.9 });
    let mono = Arc::new(Sound::new(44_100, 1, (0..5000).map(|i| (i as f32 * 0.05).sin()).collect()));
    let stereo = Arc::new(Sound::new(48_000, 2, (0..3000).map(|i| (i as f32 * 0.02).sin()).collect()));
    let mut out = vec![0.0f32; 1024 * 2];
    let mut live = Vec::with_capacity(MAX_VOICES);
    // The counter itself must not be the first allocation inside the counted part.
    assert!(heap_calls() > 0);

    let (mut in_render, mut in_game, mut renders, mut ended, mut started) = (0u64, 0u64, 0u64, 0usize, 0usize);
    for frame in 0..4000u32 {
        // The game thread's frame: start, move, stop, collect.
        let before = heap_calls();
        let t = frame as f32 * 0.01;
        h.listener(Listener { position: [f64::from(t), 0.0, 0.0], velocity: [1.0, 0.0, 0.0], right: [1.0, 0.0, 0.0] }).unwrap();
        let spatial = Spatial { position: [30.0 * f64::from(t.cos()), 1.0, 30.0 * f64::from(t.sin())], velocity: [-30.0 * t.sin(), 0.0, 30.0 * t.cos()], ..Spatial::default() };
        let params = VoiceParams { gain: 2.0 + t.sin(), pitch: 1.0 + 0.5 * t.cos(), pan: t.sin(), spatial: (frame % 2 == 0).then_some(spatial), cab: frame % 3 == 0, priority: VoiceParams::default().priority, group: 0 };
        let sound = if frame % 3 == 0 { &stereo } else { &mono };
        // One-shots that end by themselves, and loops that get stopped.
        if let Some(v) = h.play(sound, params, frame % 5 == 0) {
            started += 1;
            if frame % 5 == 0 {
                live.push(v);
            }
        }
        for v in &live {
            h.set(*v, params).unwrap();
        }
        if live.len() > 40 {
            let v = live.swap_remove(frame as usize % live.len());
            h.stop(v, if frame % 2 == 0 { 0.0 } else { 0.02 }).unwrap();
        }
        if frame % 100 == 0 {
            h.master_gain(0.5 + t.sin().abs()).unwrap();
        }
        ended += h.collect();
        in_game += heap_calls() - before;

        // The audio thread's callback, with a size that changes.
        let frames = [64usize, 480, 1024, 333][frame as usize % 4];
        let before = heap_calls();
        m.render(&mut out[..frames * 2]);
        in_render += heap_calls() - before;
        renders += 1;
    }
    // The loud mix kept the limiter busy, and voices did start and end.
    assert!(h.stats().limiter_gain() < 1.0, "the limiter never worked in this run");
    assert!(started > 3000 && ended > 3000, "{started} started, {ended} ended");
    println!("{renders} render calls with up to {} voices: {in_render} heap calls; {} game frames ({started} voices started, {ended} ended): {in_game} heap calls", h.stats().voices(), renders);
    assert_eq!(in_render, 0, "heap calls inside Mixer::render");
    assert_eq!(in_game, 0, "heap calls in the game thread's audio calls");
}
