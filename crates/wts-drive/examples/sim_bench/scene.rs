//! Shared by the `sim_bench` example and `tests/sim_alloc.rs`: a truck and the stock 53 ft dry van on a
//! flat strip (no map), and a fixed scripted input. Needs the game install (`WTS_GAME`).
#![allow(dead_code)]

use std::path::Path;

use anyhow::{Context, Result};
use wts_drive::collision::{CollisionView, CollisionWorld, SectorCollision};
use wts_drive::truck::SteeringMode;
use wts_drive::{TrailerChoice, TrailerSpec, Truck, TruckChoice, TruckSpec, Tuning};
use wts_formats::vfs::Vfs;
use wts_input::Controls;
use wts_stream::SectorId;

pub const START: [f64; 3] = [802_000.0, 0.02, 802_000.0];

pub fn game_dir() -> String {
    std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into())
}

pub fn strip() -> CollisionWorld {
    let mut world = CollisionWorld::new();
    let v = [[0.0, 0.0, 0.0], [4000.0, 0.0, 0.0], [4000.0, 0.0, 4000.0], [0.0, 0.0, 4000.0]];
    world.set_known((195..=200).map(|z| SectorId::new(200, z)));
    for z in 195..=200 {
        world.insert(SectorCollision::from_triangles(SectorId::new(200, z), [800_000.0, 0.0, f64::from(z) * 4000.0], &v, &[[0, 2, 1], [0, 3, 2]]));
    }
    world
}

/// Truck and loaded trailer, or None when the game install is missing.
pub fn build() -> Result<Truck> {
    let vfs = Vfs::open(Path::new(&game_dir())).context("game install")?;
    let spec = TruckSpec::load(&vfs, &TruckChoice { truck: "kenworth.w900", chassis: Some("6x4_mid"), engine: Some("isx15_550"), transmission: Some("18_speed_retarder") })?;
    let (_, a) = wts_freight::assets::stock(&vfs).context("no stock dry van")?;
    let trailer = TrailerSpec::load(&vfs, &TrailerChoice { chassis: &a.chassis, definition: &a.definition, body: &a.body, tire: None })?;
    let mut truck = Truck::new(spec, Tuning::default(), START, [0.0, -1.0]);
    truck.attach_trailer(trailer, 12000.0);
    truck.set_steering_mode(SteeringMode::Absolute);
    Ok(truck)
}

/// Scripted inputs for tick `i` given the last speed (m/s): hold about 15 m/s on a circle of roughly 60 to 100 m with
/// a weave, gear ups early on, a brake pulse every 50 s. Same inputs every run (the sim is deterministic).
pub fn input(i: u64, speed: f32) -> Controls {
    let t = i as f32 / 60.0;
    let phase = i % 3000;
    let brake = if (2400..2700).contains(&phase) { 0.6 } else { 0.0 };
    let throttle = if brake == 0.0 && speed < 15.0 { 0.7 } else { 0.0 };
    Controls { steer: 0.15 + 0.1 * (t * 0.5).sin(), throttle, brake, gear_up: phase % 240 == 0 && phase < 1500, ..Controls::default() }
}

/// Keeps the truck on the strip: restart position is not needed (strip is 4 km x 24 km); ticks are looked up here.
pub fn view(world: &mut CollisionWorld, at: [f64; 3]) -> CollisionView {
    world.view(at).expect("the strip is always loaded")
}
