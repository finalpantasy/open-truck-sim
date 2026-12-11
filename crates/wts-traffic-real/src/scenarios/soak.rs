//! Scenario `soak`: one simulated hour (quick: two minutes) of dense mixed traffic on a three-lane ring.
//! Goal M3: no crashes, no stuck vehicles, no unbroken deadlocks (plan §1, §4).

use std::time::Instant;

use crate::core::{Rng, VehClass};
use crate::models::Registry;
use crate::params::Preset;
use crate::road::{ring, MPH};
use crate::sim::{Config, World};
use crate::stats::{Metric, Recorder, Target};

const LANES: usize = 3;
/// Ring limit 55 mph: a mixed arterial/freeway speed, denser than the freeway scenario.
const LIMIT_MPH: f32 = 55.0;
/// Vehicles per lane per km (about 25: heavy but flowing at 55 mph, near the HCM LOS D/E border).
const DENSITY_PER_KM: f32 = 25.0;
const TRUCK_SHARE: f32 = 0.15;

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let (length, sim_s) = if quick { (2000.0f32, 120.0f32) } else { (5000.0, 3600.0) };
    let prm = Preset::Realistic.params([]).expect("realistic preset parses");
    let cfg = Config::default();
    let dt = cfg.dt;
    let stuck_timeout = cfg.stuck_timeout_s;
    let mut w = World::with_params(ring(LANES, length, LIMIT_MPH * MPH), 4096, seed, cfg, prm, &Registry::research()).expect("world builds");
    let mut rng = Rng::new(seed ^ 0x50A4_0001);
    let per_lane = (length / 1000.0 * DENSITY_PER_KM) as usize;
    for lane in 0..LANES {
        let phase = rng.range(0.0, length / per_lane as f32);
        for k in 0..per_lane {
            let class = if rng.chance(TRUCK_SHARE) { VehClass::Truck } else { VehClass::Car };
            w.spawn(lane as u32, (phase + k as f32 * length / per_lane as f32) % length, rng.range(15.0, 22.0), class);
        }
    }
    let n0 = w.fleet.count_alive();

    let mut rec = Recorder::new();
    let t0 = Instant::now();
    let steps = (sim_s / dt) as usize;
    for _ in 0..steps {
        w.step();
        rec.sample(&w);
    }
    let wall = t0.elapsed().as_secs_f32().max(1e-6);
    let alive_end = w.fleet.count_alive();

    let metric = |name: &str, value: f32, unit: &'static str, target: Target, source: &'static str| Metric { name: name.into(), value, unit, target, source };
    vec![
        metric("crashes", rec.crashes as f32, "", Target::AtMost(0.0), "goal M3, plan §4"),
        metric("stuck vehicles (over the stuck timeout, removed)", rec.removed_stuck as f32, "", Target::AtMost(0.0), "goal M3, plan §4 (timeout 60 s)"),
        metric("deadlocks unbroken (vehicles lost from the pool)", (n0 as i64 - alive_end as i64).max(0) as f32, "", Target::AtMost(0.0), "goal M3, plan §4"),
        metric("deadlock breaks used", rec.deadlock_breaks as f32, "", Target::Info, "reported only"),
        metric("vehicles revived", rec.revived as f32, "", Target::Info, "reported only"),
        metric("stuck timeout", stuck_timeout, "s", Target::Info, "Config::stuck_timeout_s"),
        metric("vehicles", n0 as f32, "", Target::Info, "reported only"),
        metric("vehicle-hours simulated", (rec.veh_s / 3600.0) as f32, "h", Target::Info, "reported only"),
        metric("sim seconds per wall second", sim_s / wall, "", Target::Info, "wall clock of this build"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_soak_has_no_crashes() {
        let m = run(1, true);
        let get = |n: &str| m.iter().find(|x| x.name.starts_with(n)).unwrap_or_else(|| panic!("missing {n}")).value;
        assert_eq!(get("crashes"), 0.0);
        assert!(get("vehicle-hours") > 0.5);
        assert!(get("sim seconds per wall second") > 0.0);
    }
}
