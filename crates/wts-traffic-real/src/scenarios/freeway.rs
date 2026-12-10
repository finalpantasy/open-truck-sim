//! Scenario `freeway`: a three-lane freeway ring at the 65 mph limit with mixed traffic, measured against
//! the highD headways, the NHTSA speed shape and the plan's lane-change signalling rule (plan §1, §4).
//!
//! The ring keeps density constant (no source or sink): each lane starts with vehicles spaced for a flow of
//! `DEMAND_PER_LANE` veh/h at the starting speed, 20 % trucks. The first part is warm-up and is not sampled.
//!
//! Two rings run, because the two sources measure at different densities. Headways and lane changes come
//! from the busy ring (`DEMAND_PER_LANE`). Speeds come from a light ring (`FREE_FLOW_DEMAND_PER_LANE`):
//! NHTSA's Speeds Survey III (DOT HS 812 485) reports the free-flow speeds of vehicles with a headway over
//! 5 s, so its sample is by construction drawn from light traffic. At 1,636 veh/h/lane only 10 to 30 % of cars
//! have such a headway and those are the slow-desired-speed drivers (fast ones are stuck behind slower
//! vehicles), so the share over the limit measured about 0.24 against 0.87 desired.

use crate::core::{Rng, VehClass};
use crate::models::Registry;
use crate::params::Preset;
use crate::road::{ring, MPH};
use crate::sim::{Config, World};
use crate::stats::{headway_metrics, safety_metrics, speed_metrics, Metric, Recorder, Target};

const LANES: usize = 3;
const LIMIT_MPH: f32 = 65.0;
/// Demand per lane (veh/h): the plan's 1,500 to 1,800 band, middle.
const DEMAND_PER_LANE: f32 = 1650.0;
/// Demand per lane (veh/h) of the free-flow speed ring: far below the point where speed starts to fall with
/// flow on a 65 mph freeway (HCM 7th ed., basic freeway segments, breakpoint above 1,000 pc/h/ln), so a
/// headway over 5 s is the normal case, as in the NHTSA sample sites. A chosen low value, not fitted.
const FREE_FLOW_DEMAND_PER_LANE: f32 = 400.0;
/// Truck share of the stream: plan §1, about 15 to 25 %.
const TRUCK_SHARE: f32 = 0.20;
/// Initial speed (m/s), about 65 mph.
const START_SPEED: f32 = 29.0;

/// Build a freeway ring seeded at `demand` veh/h/lane, run the warm-up and return it with the vehicles
/// placed per lane.
fn build(seed: u64, demand: f32, length: f32, warm_s: f32) -> (World, usize) {
    let prm = Preset::Realistic.params([]).expect("realistic preset parses");
    let road = ring(LANES, length, LIMIT_MPH * MPH);
    let cfg = Config::default();
    let dt = cfg.dt;
    let mut w = World::with_params(road, 2048, seed, cfg, prm, &Registry::research()).expect("world builds");
    let mut rng = Rng::new(seed ^ 0xF4EE_77A1);

    let spacing = START_SPEED * 3600.0 / demand;
    let per_lane = (length / spacing) as usize;
    for lane in 0..LANES {
        let phase = rng.range(0.0, spacing);
        for k in 0..per_lane {
            let s = phase + k as f32 * length / per_lane as f32;
            let class = if rng.chance(TRUCK_SHARE) { VehClass::Truck } else { VehClass::Car };
            let v = START_SPEED * rng.range(0.85, 1.0);
            w.spawn(lane as u32, s % length, v, class);
        }
    }

    for _ in 0..(warm_s / dt) as usize {
        w.step();
    }
    (w, per_lane)
}

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let (length, warm_s, sample_s) = if quick { (2000.0f32, 60.0f32, 120.0f32) } else { (6000.0, 300.0, 1800.0) };
    let (mut w, per_lane) = build(seed, DEMAND_PER_LANE, length, warm_s);
    let dt = w.cfg.dt;
    let mut rec = Recorder::new();
    for _ in 0..(sample_s / dt) as usize {
        w.step();
        rec.sample(&w);
    }

    // A longer ring: the share over the limit counts drivers, and the light ring holds few (about 50 cars at
    // 6 km), so its seed-to-seed spread (sd about 0.06) is sampling noise of the driver draw. 3x the length.
    let (mut wf, _) = build(seed ^ 0x5EED_F10E, FREE_FLOW_DEMAND_PER_LANE, length * 3.0, warm_s);
    let mut free = Recorder::new();
    for _ in 0..(sample_s / dt) as usize {
        wf.step();
        free.sample(&wf);
    }

    let mut out = headway_metrics(&mut rec);
    out.extend(speed_metrics(&mut free, LIMIT_MPH));
    let signalled = if rec.lane_changes == 0 { f32::NAN } else { rec.signalled_lc as f32 / rec.lane_changes as f32 };
    out.push(Metric {
        name: "share of lane changes signalled".into(),
        value: signalled,
        unit: "",
        // 60 % signal before and 33 % during the change (plan §3.3, Gothenburg study); the event flag is set
        // for both, so the target is their sum (93 %) with a band for sampling noise.
        target: Target::Range(0.85, 0.97),
        source: "Gothenburg study via plan §3.3 (60 % before + 33 % during)",
    });
    out.push(Metric {
        name: "lane changes per vehicle-hour".into(),
        value: rec.lane_changes as f32 / (rec.veh_s as f32 / 3600.0).max(1e-6),
        unit: "1/h",
        target: Target::Info,
        source: "reported only",
    });
    out.push(Metric {
        name: "mean flow per lane (initial)".into(),
        value: per_lane as f32 * START_SPEED * 3600.0 / length,
        unit: "veh/h",
        target: Target::Range(1500.0, 1800.0),
        source: "plan §1 demand band",
    });
    out.extend(safety_metrics(&mut rec));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_run_reports_every_metric() {
        let m = run(1, true);
        for key in ["car-car", "truck-behind-car", "truck-truck", "85th percentile / limit", "over the limit", "truck free speed", "signalled", "TTC", "crashes"] {
            assert!(m.iter().any(|x| x.name.contains(key)), "missing metric {key}");
        }
        let h = m.iter().find(|x| x.name == "mean time headway car-car").unwrap();
        assert!(h.value.is_finite() && h.value > 0.5, "car-car headway {}", h.value);
    }
}
