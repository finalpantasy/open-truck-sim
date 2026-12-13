//! Full-load level of the W900 engine, exhaust and turbo events at a held engine speed (SND-DIP-1, `sound-rules` SW-3).
//!
//! The level is flat outside rpm 1100 to 1190 and beats inside it: there the exhaust crossfades from its 900 rpm loop to its
//! 1140 rpm loop and the two sound together at different pitches. Stock's own exhaust event does the same, measured in the
//! shipped FMOD at load 1, 8 s per speed, 20 ms master meter (`A:/dev/wts-re/scratch/ro2`): share of time more than 3 dB
//! under the mean 0.00 at 1000, 0.03 at 1050, 0.26 / 0.27 / 0.25 / 0.28 at 1100 / 1130 / 1160 / 1190, 0.00 at 1250 and 1350,
//! dips down to 10 dB. So a dip at constant rpm is not a defect of our event path; what differs from stock is how long the
//! truck stays in the zone after an upshift (stock climbs out of it within a second, `sound-rules` SW-4, RP-1: rpm offset).
//!
//! Reads the player's install at test time (skipped without one).

use std::path::Path;
use std::sync::{Arc, OnceLock};

use wts_audio::mixer::{self, Config};
use wts_audio::truck_events::{EventTruck, load_event_data};
use wts_audio::truck_sound::{TruckSound, TruckSoundState};
use wts_audio::truck_synth::{RATE, SynthBank};
use wts_formats::vfs::Vfs;

const STEP: f32 = 1.0 / 60.0;

fn db(x: &[f32]) -> f32 {
    10.0 * ((x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).max(1e-12)).log10()
}

/// Share of 50 ms lines more than 3 dB under the mean of a 6 s render at constant `rpm`, load 1, after 4 s of settling.
fn dip_share(rpm: f32) -> Option<f32> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let Ok(vfs) = Vfs::open(Path::new(&game)) else {
        eprintln!("no game install at {game}: skipped");
        return None;
    };
    let read = |p: &str| vfs.read(p).ok();
    let data = load_event_data(&read, "sound/truck/kenworth_w900.bank").expect("W900 banks");
    let mut truck = EventTruck::from_loaded(&data, Arc::new(SynthBank::new(6)), Arc::new(OnceLock::new())).expect("events");
    let (mut audio, mut mix) = mixer::new(Config { rate: RATE, ..Config::default() });
    let mut buf = vec![0.0f32; (RATE as f32 * STEP) as usize * 2];
    let mut out = Vec::new();
    for i in 0..(10.0 / STEP) as usize {
        let s = TruckSoundState { engine_on: true, rpm, rpm_limit: 2500.0, torque_x: 1.0, torque_zero: 0.3, throttle: 1.0, ..TruckSoundState::default() };
        truck.update(&mut audio, &s, STEP);
        mix.render(&mut buf);
        audio.collect();
        if i as f32 * STEP >= 4.0 {
            out.extend_from_slice(&buf);
        }
    }
    let lines: Vec<f32> = out.chunks_exact(RATE as usize * 2 / 20).map(db).collect();
    let mean = db(&out);
    let share = lines.iter().filter(|&&v| v < mean - 3.0).count() as f32 / lines.len() as f32;
    println!("rpm {rpm}: mean {mean:.1} dBFS, share of lines >3 dB under the mean {share:.2}");
    Some(share)
}

#[test]
fn full_load_level_beats_only_where_stock_does() {
    for rpm in [1000.0f32, 1050.0, 1250.0, 1350.0] {
        let Some(share) = dip_share(rpm) else { return };
        assert!(share < 0.05, "rpm {rpm}: flat in stock (0.00..0.03), ours dips {share:.2} of the time");
    }
    for rpm in [1100.0f32, 1130.0, 1160.0] {
        let Some(share) = dip_share(rpm) else { return };
        assert!((0.08..0.45).contains(&share), "rpm {rpm}: stock's exhaust beats 0.25..0.28 of the time, ours {share:.2}");
    }
}
