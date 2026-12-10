//! The mixer's arithmetic: gain, pan, pitch resampling, looping, 3D, the limiter.

use std::sync::Arc;

use wts_audio::limiter::Limiter;
use wts_audio::mixer::{self, CENTRE, Config, Handle, Listener, MAX_VOICES, Mixer, REAL_VOICES, SPEED_OF_SOUND, Sound, Spatial, VoiceParams, hermite, pan_gains, spatialize};

const RATE: u32 = 48_000;

fn setup() -> (Handle, Mixer) {
    mixer::new(Config { rate: RATE, queue: 1024, ceiling: 1.0 })
}

/// Renders `frames` frames and drops the limiter's delay from the front.
fn render(m: &mut Mixer, frames: usize) -> Vec<f32> {
    let delay = m.latency_frames();
    let mut out = vec![0.0; (frames + delay) * 2];
    // Uneven call sizes, like a real device.
    let mut at = 0;
    for size in [333usize, 1024, 7, 480].iter().cycle() {
        let n = (*size * 2).min(out.len() - at);
        m.render(&mut out[at..at + n]);
        at += n;
        if at == out.len() {
            break;
        }
    }
    out.split_off(delay * 2)
}

fn sine(rate: u32, hz: f64, frames: usize, amp: f32) -> Vec<f32> {
    (0..frames).map(|i| amp * (std::f64::consts::TAU * hz * i as f64 / f64::from(rate)).sin() as f32).collect()
}

fn constant(value: f32, channels: u32) -> Arc<Sound> {
    Arc::new(Sound::new(RATE, channels, vec![value; 4800 * channels as usize]))
}

/// Frequency of a clean tone from its upward zero crossings (first to last).
fn frequency(x: &[f32]) -> f64 {
    let mut crossings = Vec::new();
    for i in 1..x.len() {
        if x[i - 1] < 0.0 && x[i] >= 0.0 {
            crossings.push(i as f64 - f64::from(x[i]) / f64::from(x[i] - x[i - 1]));
        }
    }
    (crossings.len() - 1) as f64 * f64::from(RATE) / (crossings[crossings.len() - 1] - crossings[0])
}

#[test]
fn gain_and_pan() {
    // Mono, centre: equal power on both sides.
    let (mut h, mut m) = setup();
    h.play(&constant(1.0, 1), VoiceParams { gain: 0.5, ..VoiceParams::default() }, true).unwrap();
    let out = render(&mut m, 2000);
    for f in out.chunks_exact(2) {
        assert!((f[0] - 0.5 * CENTRE).abs() < 1e-6 && (f[1] - 0.5 * CENTRE).abs() < 1e-6, "{f:?}");
    }

    // Mono, hard left and hard right.
    for (pan, want) in [(-1.0, [0.8, 0.0]), (1.0, [0.0, 0.8])] {
        let (mut h, mut m) = setup();
        h.play(&constant(1.0, 1), VoiceParams { gain: 0.8, pan, ..VoiceParams::default() }, true).unwrap();
        let out = render(&mut m, 500);
        assert!((out[200] - want[0]).abs() < 1e-6 && (out[201] - want[1]).abs() < 1e-6, "pan {pan}: {:?}", &out[200..202]);
    }
    for pan in [-1.0, -0.3, 0.0, 0.7, 1.0] {
        let g = pan_gains(pan);
        assert!((g[0] * g[0] + g[1] * g[1] - 1.0).abs() < 1e-6);
    }

    // Stereo: each channel keeps its side, scaled by the gain.
    let (mut h, mut m) = setup();
    let data: Vec<f32> = (0..4800).flat_map(|_| [0.25, -0.5]).collect();
    h.play(&Arc::new(Sound::new(RATE, 2, data)), VoiceParams { gain: 2.0, ..VoiceParams::default() }, true).unwrap();
    let out = render(&mut m, 500);
    assert!((out[100] - 0.5).abs() < 1e-6 && (out[101] + 1.0).abs() < 1e-6);

    // Two voices add.
    let (mut h, mut m) = setup();
    h.play(&constant(0.2, 2), VoiceParams::default(), true).unwrap();
    h.play(&constant(0.3, 2), VoiceParams::default(), true).unwrap();
    let out = render(&mut m, 500);
    assert!((out[300] - 0.5).abs() < 1e-6);

    // Master gain scales everything.
    let (mut h, mut m) = setup();
    h.play(&constant(0.4, 2), VoiceParams::default(), true).unwrap();
    h.master_gain(0.5).unwrap();
    let out = render(&mut m, 1000);
    assert!((out[1600] - 0.2).abs() < 1e-6);
}

#[test]
fn gain_changes_ramp_without_a_step() {
    let (mut h, mut m) = setup();
    let v = h.play(&constant(1.0, 2), VoiceParams { gain: 0.1, ..VoiceParams::default() }, true).unwrap();
    let mut out = render(&mut m, 1024);
    h.set(v, VoiceParams { gain: 0.9, ..VoiceParams::default() }).unwrap();
    out.extend(render(&mut m, 2048));
    let left: Vec<f32> = out.chunks_exact(2).map(|f| f[0]).collect();
    let biggest_step = left.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    // 0.8 spread over one block of 128 frames.
    assert!(biggest_step < 0.8 / 100.0, "step {biggest_step}");
    assert!((left[0] - 0.1).abs() < 1e-6 && (left[left.len() - 1] - 0.9).abs() < 1e-6);
}

#[test]
fn hermite_passes_through_its_points() {
    assert_eq!(hermite(3.0, 1.0, 2.0, 5.0, 0.0), 1.0);
    assert!((hermite(3.0, 1.0, 2.0, 5.0, 1.0) - 2.0).abs() < 1e-6);
    // A straight line stays a straight line.
    assert!((hermite(0.0, 1.0, 2.0, 3.0, 0.25) - 1.25).abs() < 1e-6);
}

#[test]
fn pitch_resampling() {
    // One second of 1000 Hz loops without a seam.
    let tone = Arc::new(Sound::new(RATE, 1, sine(RATE, 1000.0, RATE as usize, 0.5)));
    for pitch in [0.5f32, 1.0, 1.5, 2.0, 0.731] {
        let (mut h, mut m) = setup();
        h.play(&tone, VoiceParams { pitch, pan: -1.0, ..VoiceParams::default() }, true).unwrap();
        let out = render(&mut m, RATE as usize * 3);
        let left: Vec<f32> = out.chunks_exact(2).map(|f| f[0]).collect();
        let f = frequency(&left);
        let want = 1000.0 * f64::from(pitch);
        assert!((f - want).abs() < 0.01, "pitch {pitch}: {f} Hz, want {want}");
        // Against the ideal sine: the interpolation error stays small, and the
        // amplitude holds over three seconds and two or more trips round the loop.
        // (The first frames are skipped: before the sound there is silence, not sine.)
        let worst = left.iter().enumerate().skip(8).map(|(i, s)| (s - 0.5 * (std::f64::consts::TAU * want * i as f64 / f64::from(RATE)).sin() as f32).abs()).fold(0.0f32, f32::max);
        assert!(worst < 2e-3, "pitch {pitch}: off the ideal sine by {worst}");
    }

    // A 24 kHz sound in a 48 kHz mixer plays at its own speed.
    let (mut h, mut m) = setup();
    h.play(&Arc::new(Sound::new(24_000, 1, sine(24_000, 440.0, 24_000, 0.5))), VoiceParams { pan: -1.0, ..VoiceParams::default() }, true).unwrap();
    let out = render(&mut m, RATE as usize);
    let left: Vec<f32> = out.chunks_exact(2).map(|f| f[0]).collect();
    assert!((frequency(&left) - 440.0).abs() < 0.01);

    // A pitch change glides: the frequency after it is the new one.
    let (mut h, mut m) = setup();
    let v = h.play(&tone, VoiceParams { pan: -1.0, ..VoiceParams::default() }, true).unwrap();
    render(&mut m, 4800);
    h.set(v, VoiceParams { pitch: 1.25, pan: -1.0, ..VoiceParams::default() }).unwrap();
    render(&mut m, 4800);
    let out = render(&mut m, RATE as usize);
    let left: Vec<f32> = out.chunks_exact(2).map(|f| f[0]).collect();
    assert!((frequency(&left) - 1250.0).abs() < 0.01);
}

#[test]
fn one_shot_ends_and_its_slot_comes_back() {
    let (mut h, mut m) = setup();
    let sound = Arc::new(Sound::new(RATE, 1, vec![0.5; 1000]));
    let v = h.play(&sound, VoiceParams { pan: -1.0, ..VoiceParams::default() }, false).unwrap();
    assert_eq!(Arc::strong_count(&sound), 2);
    let out = render(&mut m, 3000);
    let left: Vec<f32> = out.chunks_exact(2).map(|f| f[0]).collect();
    assert!((left[500] - 0.5).abs() < 1e-6);
    // The interpolation rings for a frame or two past the end, then silence.
    assert!(left[1003..].iter().all(|s| *s == 0.0));
    assert!(h.is_live(v));
    assert_eq!(h.collect(), 1);
    assert!(!h.is_live(v));
    assert_eq!(Arc::strong_count(&sound), 1);
    assert_eq!(h.free_voices(), MAX_VOICES);
    // Commands for the ended voice do nothing, even after its slot is reused.
    let v2 = h.play(&sound, VoiceParams { gain: 0.5, pan: -1.0, ..VoiceParams::default() }, true).unwrap();
    h.set(v, VoiceParams { gain: 100.0, ..VoiceParams::default() }).unwrap();
    h.stop(v, 0.0).unwrap();
    let out = render(&mut m, 2000);
    assert!((out[2000] - 0.25).abs() < 1e-6);
    assert!(h.is_live(v2));
}

#[test]
fn stop_fades_out() {
    let (mut h, mut m) = setup();
    let sound = constant(1.0, 2);
    let v = h.play(&sound, VoiceParams::default(), true).unwrap();
    render(&mut m, 1024);
    h.stop(v, 0.1).unwrap();
    let out = render(&mut m, 9600);
    let left: Vec<f32> = out.chunks_exact(2).map(|f| f[0]).collect();
    assert!(left.windows(2).all(|w| w[1] <= w[0] + 1e-6), "the fade only goes down");
    assert!(left[2400] > 0.4 && left[2400] < 0.6, "half way after 50 ms: {}", left[2400]);
    assert!(left[4800 + 256..].iter().all(|s| *s == 0.0));
    assert_eq!(h.collect(), 1);
    assert_eq!(Arc::strong_count(&sound), 1);
}

#[test]
fn every_voice_at_once_and_one_too_many() {
    let (mut h, mut m) = setup();
    let sound = constant(0.001, 2);
    let voices: Vec<_> = (0..MAX_VOICES).map(|_| h.play(&sound, VoiceParams::default(), true).unwrap()).collect();
    assert!(h.play(&sound, VoiceParams::default(), true).is_none());
    let out = render(&mut m, 1000);
    assert!((out[1000] - 0.001 * REAL_VOICES as f32).abs() < 1e-5);
    assert_eq!(h.stats().voices(), REAL_VOICES as u32);
    for v in voices {
        h.stop(v, 0.0).unwrap();
    }
    render(&mut m, 1000);
    assert_eq!(h.collect(), MAX_VOICES);
    assert_eq!(Arc::strong_count(&sound), 1);
}

#[test]
fn position_sets_level_pan_and_doppler() {
    let listener = Listener::default();
    let at = |x: f64, z: f64, velocity: [f32; 3]| Spatial { position: [x, 0.0, z], velocity, min_distance: 2.0, max_distance: 100.0, doppler: 1.0 };

    // Level: full inside the minimum distance, then 1/distance, flat past the maximum.
    assert_eq!(spatialize(&listener, &at(0.0, -1.0, [0.0; 3])).0, 1.0);
    assert!((spatialize(&listener, &at(0.0, -4.0, [0.0; 3])).0 - 0.5).abs() < 1e-6);
    assert!((spatialize(&listener, &at(0.0, -20.0, [0.0; 3])).0 - 0.1).abs() < 1e-6);
    assert!((spatialize(&listener, &at(0.0, -5000.0, [0.0; 3])).0 - 0.02).abs() < 1e-6);

    // Pan: right is +X for the default listener.
    assert!((spatialize(&listener, &at(10.0, 0.0, [0.0; 3])).1 - 1.0).abs() < 1e-6);
    assert!((spatialize(&listener, &at(-10.0, 0.0, [0.0; 3])).1 + 1.0).abs() < 1e-6);
    assert!(spatialize(&listener, &at(0.0, -10.0, [0.0; 3])).1.abs() < 1e-6);

    // Doppler: a source coming at 34.3 m/s is heard 1/(1 - 0.1) higher; going away, 1/(1 + 0.1).
    let v = SPEED_OF_SOUND * 0.1;
    assert!((spatialize(&listener, &at(0.0, -50.0, [0.0, 0.0, v])).2 - 1.0 / 0.9).abs() < 1e-5);
    assert!((spatialize(&listener, &at(0.0, -50.0, [0.0, 0.0, -v])).2 - 1.0 / 1.1).abs() < 1e-5);
    // The listener driving toward a still source: 1 + 0.1.
    let moving = Listener { velocity: [0.0, 0.0, -v], ..listener };
    assert!((spatialize(&moving, &at(0.0, -50.0, [0.0; 3])).2 - 1.1).abs() < 1e-5);
    // Moving together: no shift. Sideways: no shift.
    assert!((spatialize(&moving, &at(0.0, -50.0, [0.0, 0.0, -v])).2 - 1.0).abs() < 1e-6);
    assert!((spatialize(&listener, &at(0.0, -50.0, [v, 0.0, 0.0])).2 - 1.0).abs() < 1e-6);
    // Far from the map centre the result is the same (positions are 64-bit).
    let far = Listener { position: [8.0e6, 0.0, -8.0e6], ..listener };
    let s = Spatial { position: [8.0e6 + 3.0, 0.0, -8.0e6 - 4.0], velocity: [0.0; 3], min_distance: 1.0, max_distance: 100.0, doppler: 1.0 };
    let (level, pan, _) = spatialize(&far, &s);
    assert!((level - 0.2).abs() < 1e-6 && (pan - 0.6).abs() < 1e-6);

    // Through the mixer: a 1000 Hz source to the right, 4 m away, coming closer at 10% of the speed of sound.
    let (mut h, mut m) = setup();
    let tone = Arc::new(Sound::new(RATE, 1, sine(RATE, 1000.0, RATE as usize, 0.5)));
    let spatial = Spatial { position: [4.0, 0.0, 0.0], velocity: [-v, 0.0, 0.0], min_distance: 2.0, max_distance: 100.0, doppler: 1.0 };
    h.play(&tone, VoiceParams { spatial: Some(spatial), ..VoiceParams::default() }, true).unwrap();
    let out = render(&mut m, RATE as usize);
    let right: Vec<f32> = out.chunks_exact(2).map(|f| f[1]).collect();
    assert!(out.chunks_exact(2).all(|f| f[0].abs() < 1e-6), "nothing on the left");
    let peak = right.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    assert!((peak - 0.25).abs() < 1e-3, "half level at twice the minimum distance: {peak}");
    assert!((frequency(&right) - 1000.0 / 0.9).abs() < 0.02);
}

#[test]
fn limiter_holds_the_ceiling_without_clipping() {
    // Sixteen full-scale voices at slightly different pitches: the sum reaches 16.
    let (mut h, mut m) = mixer::new(Config { rate: RATE, queue: 1024, ceiling: 0.9 });
    let tone = Arc::new(Sound::new(RATE, 2, sine(RATE, 200.0, RATE as usize, 1.0).into_iter().flat_map(|s| [s, s]).collect()));
    for i in 0..16 {
        h.play(&tone, VoiceParams { pitch: 1.0 + i as f32 * 0.013, ..VoiceParams::default() }, true).unwrap();
    }
    let out = render(&mut m, RATE as usize * 2);
    let peak = out.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    assert!(peak <= 0.9, "peak {peak}");
    assert!(peak > 0.85, "the limiter uses the room it has: {peak}");
    assert!(h.stats().limiter_gain() < 1.0);
    // Not clipped: no run of samples stuck at the ceiling.
    let stuck = out.chunks_exact(2).map(|f| f[0]).collect::<Vec<_>>().windows(3).filter(|w| w.iter().all(|s| s.abs() >= 0.9)).count();
    assert_eq!(stuck, 0, "flat tops");
}

#[test]
fn limiter_alone() {
    // Under the ceiling: the signal comes out as it went in, only later.
    let mut l = Limiter::new(RATE, 0.9);
    let quiet: Vec<f32> = sine(RATE, 300.0, 4000, 0.89).into_iter().flat_map(|s| [s, -s]).collect();
    let mut buf = quiet.clone();
    assert_eq!(l.process(&mut buf), 1.0);
    let d = l.delay() * 2;
    assert_eq!(&buf[d..], &quiet[..quiet.len() - d]);

    // Random bursts up to 30 times over: never over the ceiling, and the gain
    // is already down when each burst comes out (no hard clipping needed).
    let mut l = Limiter::new(RATE, 0.9);
    let mut seed = 12345u32;
    let mut rnd = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1 << 24) as f32
    };
    let mut input = Vec::new();
    for burst in 0..200 {
        let amp = if burst % 3 == 0 { 30.0 * rnd() } else { 0.5 * rnd() };
        for _ in 0..(50.0 + 600.0 * rnd()) as usize {
            input.extend([amp * (rnd() * 2.0 - 1.0), amp * (rnd() * 2.0 - 1.0)]);
        }
    }
    let mut buf = input.clone();
    let floor = l.process(&mut buf);
    assert!(floor < 0.05);
    assert!(buf.iter().all(|s| s.abs() <= 0.9));
    // Output over input (delayed) is the gain: it is the same on both channels
    // of a frame (a clamp would break that) and it moves smoothly.
    let d = l.delay() * 2;
    let mut last: Option<f32> = None;
    for (o, i) in buf[d..].chunks_exact(2).zip(input.chunks_exact(2)) {
        if i[0].abs() > 0.05 && i[1].abs() > 0.05 {
            let (g0, g1) = (o[0] / i[0], o[1] / i[1]);
            assert!((g0 - g1).abs() < 1e-4 * g0.max(1e-3) + 1e-6, "gains {g0} {g1}");
            assert!(g0 <= 1.0 + 1e-6);
            if let Some(p) = last {
                assert!((g0 - p).abs() < 0.01, "gain jumped {p} -> {g0}");
            }
            last = Some(g0);
        } else {
            last = None;
        }
    }

    // A value that is not a number does not get out or stick.
    let mut l = Limiter::new(RATE, 0.9);
    let mut buf = vec![0.5; 2000];
    buf[100] = f32::NAN;
    buf[101] = f32::INFINITY;
    l.process(&mut buf);
    assert!(buf.iter().all(|s| s.is_finite()));
    assert_eq!(buf[1999], 0.5);
}

#[test]
fn cab_voices_run_through_the_cab_path_and_the_rest_do_not() {
    use wts_audio::mixer::Filter;
    let (mut h, mut m) = setup();
    // Two parallel paths on the cab sum: half level unfiltered, and a -12 dB low shelf at 200 Hz (DC gets all of it).
    let mut shelf = Filter::PASS;
    shelf.sections[0] = wts_audio::cab_eq::section(7, 200.0, 0.71, -12.0, RATE as f32).unwrap();
    shelf.count = 1;
    h.cab_paths([Filter { gain: 0.5, ..Filter::PASS }, shelf, Filter::OFF]).unwrap();
    h.play(&constant(0.4, 2), VoiceParams { cab: true, ..VoiceParams::default() }, true).unwrap();
    h.play(&constant(0.1, 2), VoiceParams::default(), true).unwrap();
    let out = render(&mut m, 4000);
    let want = 0.4 * 0.5 + 0.4 * 10f32.powf(-12.0 / 20.0) + 0.1;
    for f in out[3000 * 2..].chunks_exact(2) {
        assert!((f[0] - want).abs() < 1e-3 && (f[1] - want).abs() < 1e-3, "{f:?} want {want}");
    }
}
