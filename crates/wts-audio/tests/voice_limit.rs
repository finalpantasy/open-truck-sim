//! The voice limit of sound-complete.md section 11 (VL-1..VL-6): 128 real voices out of 512, the rest virtual.

use std::sync::Arc;

use wts_audio::mixer::{self, CORE_CLASS_PRIORITY, Config, Handle, MAX_VOICES, Mixer, PRIORITY_DEFAULT, REAL_VOICES, Sound, VIRTUAL_THRESHOLD, VoiceParams, core_priority};

fn setup() -> (Handle, Mixer) {
    mixer::new(Config { rate: 48_000, queue: 2048, ceiling: 1.0 })
}

fn constant(v: f32, frames: usize) -> Arc<Sound> {
    Arc::new(Sound::new(48_000, 1, vec![v; frames]))
}

/// Renders `frames` frames and returns the last left sample.
fn tail(m: &mut Mixer, frames: usize) -> f32 {
    let mut out = vec![0.0f32; frames * 2];
    m.render(&mut out);
    out[frames * 2 - 2]
}

/// VL-1: 128 real voices, 512 in all; the 513th is refused (VL-5: the case is not modeled).
// sound-complete 11, 11.1, 11.2, 11.5, VL-1, VL-5: at most 128 real of 512.
#[test]
fn vl1_caps_128_real_of_512() {
    assert_eq!((REAL_VOICES, MAX_VOICES), (128, 512));
    let (mut h, mut m) = setup();
    let s = constant(0.001, 48_000);
    for _ in 0..MAX_VOICES {
        assert!(h.play(&s, VoiceParams::default(), true).is_some());
    }
    assert!(h.play(&s, VoiceParams::default(), true).is_none());
    tail(&mut m, 512);
    assert_eq!(h.stats().voices(), REAL_VOICES as u32, "512 live voices, 128 real");
}

/// VL-2, VL-3: under 0.001 a voice is virtual with no other voice involved, and it keeps advancing (it ends on time).
// sound-complete 11.1, 11.5, VL-2, VL-3: under 0.001 a voice goes virtual and keeps running.
#[test]
fn vl3_quiet_voice_is_virtual_and_keeps_running() {
    assert_eq!(VIRTUAL_THRESHOLD, 0.001);
    let (mut h, mut m) = setup();
    let s = constant(0.5, 1000);
    h.play(&s, VoiceParams { gain: 0.0009, ..VoiceParams::default() }, false).unwrap();
    assert_eq!(tail(&mut m, 128), 0.0);
    assert_eq!(h.stats().voices(), 0, "under the threshold: virtual");
    tail(&mut m, 2000);
    assert_eq!(h.collect(), 1, "it ran to its end while virtual");
    h.play(&s, VoiceParams { gain: 0.0011, ..VoiceParams::default() }, true).unwrap();
    assert!(tail(&mut m, 2000) > 0.0);
    assert_eq!(h.stats().voices(), 1, "over the threshold: real");
}

/// VL-4: real voices full: nothing is dropped, the lowest priority number then the loudest voices are real, the
/// loser is virtual, and it comes back when a real voice frees up.
// sound-complete 11.2, 11.5, VL-4: priority, then audibility; nothing is dropped.
#[test]
fn vl4_priority_then_audibility_and_return() {
    // The 128 filler voices play silence, so only the probe adds to the output (0.3 * 0.05 when real).
    let silent = constant(0.0, 48_000);
    let probe_sound = constant(0.3, 48_000);
    // Equal priority: the probe is the quietest, so it is the virtual one.
    let (mut h, mut m) = setup();
    let fillers: Vec<_> = (0..REAL_VOICES).map(|_| h.play(&silent, VoiceParams { gain: 0.2, ..VoiceParams::default() }, true).unwrap()).collect();
    let probe = h.play(&probe_sound, VoiceParams { gain: 0.05, ..VoiceParams::default() }, true).expect("nothing is dropped");
    assert_eq!(tail(&mut m, 1000), 0.0, "the quietest of equal priority is virtual");
    assert_eq!(h.collect(), 0);
    assert!(h.is_live(probe));
    // A real voice frees up: the probe comes back.
    h.stop(fillers[0], 0.0).unwrap();
    tail(&mut m, 1000);
    assert!(tail(&mut m, 1000) > 0.0, "the virtual voice returns when a real one frees up");

    // A lower priority number wins even when quieter: a filler goes virtual instead of the probe.
    let (mut h, mut m) = setup();
    for _ in 0..REAL_VOICES {
        h.play(&silent, VoiceParams { gain: 0.2, ..VoiceParams::default() }, true).unwrap();
    }
    h.play(&probe_sound, VoiceParams { gain: 0.05, priority: 10, ..VoiceParams::default() }, true).unwrap();
    assert!(tail(&mut m, 1000) > 0.0, "a higher-priority voice is never taken by a lower-priority one");
    assert_eq!(h.stats().voices(), REAL_VOICES as u32);
    assert!(PRIORITY_DEFAULT == 128);
}

/// VL-6: core sounds take their class's priority, or their own when it is 0 or more.
// sound-complete 11.3, 11.5, VL-6: the 20-class priority table.
#[test]
fn vl6_core_class_priorities() {
    assert_eq!(CORE_CLASS_PRIORITY.len(), 20);
    assert_eq!((core_priority(0, -1), core_priority(1, -1), core_priority(12, -1), core_priority(18, -1)), (256, 70, 10, 200));
    assert_eq!(core_priority(8, 33), 33);
    assert_eq!(core_priority(8, 0), 0);
}

// sound-complete 11.2, 11.3, 11.5, VL-4, VL-7, VL-10: the mixer sets no stealing mode and has no per-event cap, so 130 voices
// of one kind all keep running; the quietest are virtual, none is stopped.
#[test]
fn vl7_no_voice_is_stolen_among_equals() {
    let (mut h, mut m) = setup();
    let s = constant(0.2, 48_000);
    let mut ids = Vec::new();
    for _ in 0..130 {
        ids.push(h.play(&s, VoiceParams::default(), true).expect("voice"));
    }
    tail(&mut m, 512);
    assert_eq!(h.stats().voices(), REAL_VOICES as u32, "128 real; the other two stay virtual, none is dropped");
}
