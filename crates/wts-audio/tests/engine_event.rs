//! The truck's own engine events, read from the player's install at test time (skipped without one):
//! a scripted engine stop and restart must play the event's own run-down, then fall silent, then sound again
//! after the next start (sound audit E1 to E4). `WTS_GAME` points at the install.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use wts_audio::mixer::{self, Config};
use wts_audio::truck_events::{EventTruck, load_event_data};
use wts_audio::truck_sound::{Surface, TruckSound, TruckSoundState, WheelSet};
use wts_audio::truck_synth::{RATE, SynthBank};
use wts_formats::vfs::Vfs;

const STEP: f32 = 1.0 / 60.0;

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

#[test]
fn engine_stops_with_its_run_down_and_starts_again() {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let Ok(vfs) = Vfs::open(Path::new(&game)) else {
        eprintln!("no game install at {game}: skipped");
        return;
    };
    let read = |p: &str| vfs.read(p).ok();
    let data = load_event_data(&read, "sound/truck/kenworth_w900.bank").expect("W900 banks");
    let mut truck = EventTruck::from_loaded(&data, Arc::new(SynthBank::new(6)), Arc::new(OnceLock::new())).expect("events");
    let (mut audio, mut mix) = mixer::new(Config { rate: RATE, ..Config::default() });

    // Script, seconds: 0-4 running at idle, 4-10 off, 10-11.5 cranking, 11.5-15 running.
    let frames_per_step = (RATE as f32 * STEP) as usize;
    let mut level = Vec::new();
    let mut buf = vec![0.0f32; frames_per_step * 2];
    for i in 0..(15.0 / STEP) as usize {
        let t = i as f32 * STEP;
        let on = !(4.0..11.5).contains(&t);
        let cranking = (10.0..11.5).contains(&t);
        let s = TruckSoundState { engine_on: on, cranking, rpm: if on { 600.0 } else if cranking { 200.0 } else { 0.0 }, torque_x: 0.3, torque_zero: 0.3, ..TruckSoundState::default() };
        truck.update(&mut audio, &s, STEP);
        mix.render(&mut buf);
        audio.collect();
        level.push((t, rms(&buf)));
    }
    let window = |a: f32, b: f32| {
        let v: Vec<f32> = level.iter().filter(|(t, _)| (a..b).contains(t)).map(|x| x.1).collect();
        v.iter().sum::<f32>() / v.len().max(1) as f32
    };
    for k in 0..30 {
        let a = k as f32 * 0.5;
        println!("{a:5.1} s {:.4}", window(a, a + 0.5));
    }
    let (idle, run_down, silent, restarted) = (window(2.0, 4.0), window(4.2, 5.0), window(9.0, 10.0), window(13.0, 15.0));
    println!("idle {idle:.4}, run-down {run_down:.4}, off {silent:.5}, after restart {restarted:.4}");
    assert!(idle > 1e-3, "no idle");
    assert!(run_down > 0.1 * idle, "the stop part is silenced: {run_down} against idle {idle}");
    assert!(silent < 0.05 * idle, "still sounding with the engine off: {silent}");
    assert!(restarted > 0.5 * idle, "no engine after the restart: {restarted} against {idle}");
}

#[test]
fn the_w900_plays_its_own_horn_and_air_brake_and_no_air_gear() {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let Ok(vfs) = Vfs::open(Path::new(&game)) else {
        eprintln!("no game install at {game}: skipped");
        return;
    };
    let read = |p: &str| vfs.read(p).ok();
    let refs = wts_audio::truck_slots::resolve(&read, "kenworth.w900");
    let find = |slot: &str| refs.iter().find(|r| r.slot == slot).map(|r| (r.bank.as_str(), r.event.as_str()));
    // The truck's own lists (def/vehicle/truck/kenworth.w900/*/sound.sui), not the default soundrefs.
    assert_eq!(find("horn"), Some(("sound/truck/horn_02.bank", "horn/horn_02")));
    assert_eq!(find("air_horn"), Some(("sound/truck/air_horn_04.bank", "horn_air/air_horn_04")));
    assert_eq!(find("air_brake"), Some(("sound/truck/effects.bank", "effects/air_brake")));
    assert!(!refs.iter().any(|r| r.slot.starts_with("air_gear")));
    let protos = wts_audio::truck_slots::load_slots(&read, &refs, wts_audio::truck_slots::ONE_SHOT_SLOTS);
    let mut slots = wts_audio::truck_slots::SlotEvents::new(&protos);
    for s in ["horn", "air_horn", "air_brake", "stick_park_brake", "stick_park_brake_off", "blinker_on", "hook_attach"] {
        assert!(slots.has(s), "{s} did not load");
    }
    // The horn sounds while held and ends after release (its own tail).
    let (mut audio, mut mix) = mixer::new(Config { rate: RATE, ..Config::default() });
    let mut buf = vec![0.0f32; (RATE as f32 * STEP) as usize * 2];
    let mut level = Vec::new();
    for i in 0..(3.0 / STEP) as usize {
        let t = i as f32 * STEP;
        slots.hold("horn", t < 1.0);
        slots.update(&mut audio, STEP, &|_, _| 1.0);
        mix.render(&mut buf);
        audio.collect();
        level.push(rms(&buf));
    }
    let held = level[20..55].iter().sum::<f32>() / 35.0;
    let after = level[150..].iter().sum::<f32>() / level[150..].len() as f32;
    println!("horn held {held:.4}, 1.5 s after release {after:.5}");
    assert!(held > 0.01 && after < 0.05 * held);
}


/// `sound-rules` E6-2, E6-3: a Volvo rig runs six tractor tire emitters, four trailer tire emitters and two aero events, and
/// each wheel plays only its current surface: a change of surface moves every wheel to the new event in one frame.
#[test]
fn a_rig_runs_one_tire_event_per_axle_side() {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let Ok(vfs) = Vfs::open(Path::new(&game)) else {
        eprintln!("no game install at {game}: skipped");
        return;
    };
    let read = |p: &str| vfs.read(p).ok();
    let data = load_event_data(&read, "sound/truck/kenworth_w900.bank").expect("W900 banks");
    let mut truck = EventTruck::from_loaded(&data, Arc::new(SynthBank::new(6)), Arc::new(OnceLock::new())).expect("events");
    assert_eq!(truck.tire_counts(), (0, 0), "nothing plays before the first frame");
    let (mut audio, _mix) = mixer::new(Config { rate: RATE, ..Config::default() });
    let tractor = [[-0.56, -1.91, -1.43], [1.70, -1.91, -1.43], [-0.40, -1.90, 3.47], [1.53, -1.90, 3.47], [-0.39, -1.90, 4.86], [1.53, -1.90, 4.86]];
    let trailer = [[-0.37, -1.87, 13.10], [1.51, -1.88, 13.07], [-0.39, -1.88, 15.84], [1.52, -1.87, 15.88]];
    let mut s = TruckSoundState { speed: 14.0, wheels: WheelSet::from_offsets(&tractor, &trailer), ..TruckSoundState::default() };
    truck.update(&mut audio, &s, STEP);
    assert_eq!(truck.tire_counts(), (6, 4));
    assert_eq!(truck.instance_counts(), (10, 2));
    assert!(truck.tractor_surfaces().iter().take(6).all(|x| *x == Some(Surface::Asphalt)));
    s.surface = Surface::Gravel;
    truck.update(&mut audio, &s, STEP);
    assert!(truck.tractor_surfaces().iter().take(6).all(|x| *x == Some(Surface::Gravel)), "{:?}", truck.tractor_surfaces());
    s.wheels = WheelSet::from_offsets(&tractor[..2], &[]);
    truck.update(&mut audio, &s, STEP);
    assert_eq!(truck.tire_counts(), (2, 0));
}
