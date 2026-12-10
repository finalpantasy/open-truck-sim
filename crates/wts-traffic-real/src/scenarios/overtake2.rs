//! Scenario `overtake2` (complaint 9, overtaking on two-lane roads). Two-lane rural road at 55 mph with
//! passing zones, slow trucks, faster cars and oncoming traffic, Realistic preset.
//!
//! Targets (cited):
//! - passes started in no-passing zones: 0 (MUTCD 2009 sec. 3B.02 and 3B.03: no passing past a solid
//!   yellow centre line; the model must not start a pass outside a dashed stretch).
//! - head-on crashes: 0 (a pass is only started and continued with oncoming clearance; NCHRP 605).
//! - minimum oncoming gap when the pass ends: at least 30 ft (9.1 m), the low end of the AASHTO Green
//!   Book 2018 sec. 3.2.4 clearance length d3 (Table 3-4: 30 to 180 ft over 20 to 70 mph passing speeds), and
//!   at least 1 s of closing time, the low end of the 1 to 3 s clearances NCHRP 605 observed.
//! - platoon length behind trucks: reported only (HCM 7th ed. ch. 15 counts followers at headways of
//!   3 s or less, used here as the platoon rule).

use crate::core::{flag, Rng, VehClass};
use crate::models::Registry;
use crate::params::{Params, Preset};
use crate::road::{self, MPH};
use crate::sim::{Config, Event, World};
use crate::stats::{Metric, Target};

/// Followers within this time headway (s) are in the platoon (HCM 7th ed. ch. 15 follower rule).
const PLATOON_HEADWAY: f32 = 3.0;
/// Truck desired speed as a fraction of the limit (a loaded truck on a rural two-lane road). Chosen.
const TRUCK_V0: f32 = 0.7;
/// Mean arrival gap (s) per direction: about 300 veh/h one way, a light rural road. Chosen.
const MEAN_GAP_S: f32 = 12.0;
const TRUCK_SHARE: f32 = 0.3;
/// AASHTO Green Book 2018 Table 3-4, d3 low end: 30 ft.
const D3_MIN_M: f32 = 30.0 * 0.3048;
/// NCHRP 605 accepted clearance, low end (s).
const CLEARANCE_MIN_S: f32 = 1.0;

/// Everything one run measured.
#[derive(Clone, Debug)]
pub struct Run {
    pub started: u32,
    pub done: u32,
    pub aborted: u32,
    pub in_no_pass_zone: u32,
    pub head_on: u32,
    pub min_gap_m: f32,
    pub min_gap_s: f32,
    pub platoon_mean: f32,
    pub platoon_max: u32,
    pub spawned: u32,
}

fn spawn_one(w: &mut World, rng: &mut Rng, lane: u32, s: f32, limit: f32) -> bool {
    let truck = rng.chance(TRUCK_SHARE);
    let (class, v) = if truck { (VehClass::Truck, TRUCK_V0 * limit) } else { (VehClass::Car, limit) };
    match w.spawn(lane, s, v, class) {
        Some(id) => {
            if truck {
                w.fleet.driver[id as usize].v0_factor = TRUCK_V0;
            }
            true
        }
        None => false,
    }
}

/// Followers directly behind each slow truck on lane 0 (eastbound), by the time-headway rule.
fn platoons(w: &World, out: &mut Vec<u32>) {
    let f = &w.fleet;
    let mut ids: Vec<usize> = (0..f.high).filter(|&i| f.alive(i) && f.lane[i] == 0 && !w.opp[i]).collect();
    ids.sort_by(|&a, &b| f.s[a].total_cmp(&f.s[b]));
    for (k, &t) in ids.iter().enumerate() {
        if f.class[t] != VehClass::Truck || f.flags[t] & flag::CRASHED != 0 {
            continue;
        }
        // Only a truck that holds somebody up (below the cars' desired speed) leads a platoon.
        let mut lead = t;
        let mut n = 0;
        for &b in ids[..k].iter().rev() {
            let gap = f.s[lead] - f.length[lead] - f.s[b];
            if f.v[b] < 1.0 || gap / f.v[b] > PLATOON_HEADWAY {
                break;
            }
            n += 1;
            lead = b;
        }
        out.push(n);
    }
}

/// Run one pass-scenario world and measure it.
pub fn simulate(seed: u64, quick: bool, prm: Params) -> Run {
    let limit = 55.0 * MPH;
    let (len, secs) = if quick { (4000.0, 300.0) } else { (8000.0, 1800.0) };
    // Dashed (passing) stretches of the eastbound lane, solid yellow between them.
    let zones: Vec<(f32, f32)> = (0..(len / 2000.0) as usize).map(|k| (k as f32 * 2000.0 + 400.0, k as f32 * 2000.0 + 1500.0)).collect();
    let road = road::two_lane(len, limit, &zones);
    let mut w = World::with_params(road, 96, seed, Config::default(), prm, &Registry::research()).expect("research models");
    let mut rng = Rng::new(seed ^ 0x0517_E2A2);
    let dt = w.cfg.dt;
    let mut r = Run {
        started: 0,
        done: 0,
        aborted: 0,
        in_no_pass_zone: 0,
        head_on: 0,
        min_gap_m: f32::INFINITY,
        min_gap_s: f32::INFINITY,
        platoon_mean: f32::NAN,
        platoon_max: 0,
        spawned: 0,
    };
    // Start with a truck and two cars behind it, and some oncoming traffic.
    for (s, truck) in [(900.0, true), (850.0, false), (800.0, false), (700.0, true), (650.0, false)] {
        let (class, v) = if truck { (VehClass::Truck, TRUCK_V0 * limit) } else { (VehClass::Car, limit * 0.9) };
        if let Some(id) = w.spawn(0, s - 300.0, v, class) {
            if truck {
                w.fleet.driver[id as usize].v0_factor = TRUCK_V0;
            }
        }
    }
    for s in [200.0, 900.0, 1700.0] {
        w.spawn(1, s, limit, VehClass::Car);
    }
    let (mut psum, mut pn) = (0u64, 0u64);
    let mut plat = Vec::with_capacity(32);
    let steps = (secs / dt) as u32;
    for k in 0..steps {
        for lane in [0u32, 1] {
            if rng.chance(dt / MEAN_GAP_S) && spawn_one(&mut w, &mut rng, lane, 0.0, limit) {
                r.spawned += 1;
            }
        }
        w.step();
        for e in w.events.iter() {
            match *e {
                Event::PassStart { id } => {
                    r.started += 1;
                    if !w.road.passing_at(w.fleet.lane[id as usize], w.fleet.s[id as usize]) {
                        r.in_no_pass_zone += 1;
                    }
                }
                Event::PassAbort { .. } => r.aborted += 1,
                Event::PassDone { id } => {
                    r.done += 1;
                    let i = id as usize;
                    let ln = *w.road.lane(w.fleet.lane[i]);
                    let so = ln.oncoming_offset - w.fleet.s[i];
                    let near = (0..w.fleet.high)
                        .filter(|&j| w.fleet.alive(j) && w.fleet.lane[j] == ln.oncoming && !w.opp[j] && w.fleet.s[j] <= so)
                        .max_by(|&a, &b| w.fleet.s[a].total_cmp(&w.fleet.s[b]));
                    if let Some(j) = near {
                        let gap = so - w.fleet.s[j];
                        let closing = (w.fleet.v[i] + w.fleet.v[j]).max(0.1);
                        r.min_gap_m = r.min_gap_m.min(gap);
                        r.min_gap_s = r.min_gap_s.min(gap / closing);
                    }
                }
                Event::Crash { a, b } => {
                    // A passer keeps its home lane in the fleet, so a head-on pair is on different lanes.
                    let (la, lb) = (w.fleet.lane[a as usize], w.fleet.lane[b as usize]);
                    if la != lb {
                        r.head_on += 1;
                    }
                }
                _ => {}
            }
        }
        if k % 50 == 0 {
            plat.clear();
            platoons(&w, &mut plat);
            for &n in &plat {
                psum += n as u64;
                pn += 1;
                r.platoon_max = r.platoon_max.max(n);
            }
        }
    }
    if pn > 0 {
        r.platoon_mean = psum as f32 / pn as f32;
    }
    r
}

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let prm = Preset::Realistic.params([]).expect("realistic preset");
    let r = simulate(seed, quick, prm);
    let m = |name: &str, value: f32, unit: &'static str, target: Target, source: &'static str| Metric {
        name: name.to_string(),
        value,
        unit,
        target,
        source,
    };
    let fin = |x: f32| if x.is_finite() { x } else { f32::NAN };
    vec![
        m("passes started", r.started as f32, "count", Target::Info, "reported"),
        m("passes completed", r.done as f32, "count", Target::AtLeast(1.0), "plan sec. 4: slow trucks get passed in dashed zones"),
        m("passes aborted", r.aborted as f32, "count", Target::Info, "reported"),
        m("passes started in no-passing zones", r.in_no_pass_zone as f32, "count", Target::AtMost(0.0), "MUTCD 2009 sec. 3B.02/3B.03"),
        m("head-on crashes", r.head_on as f32, "count", Target::AtMost(0.0), "plan sec. 4 safety rule; NCHRP 605"),
        m("min oncoming gap at pass end", fin(r.min_gap_m), "m", Target::AtLeast(D3_MIN_M), "AASHTO Green Book 2018 Table 3-4, d3 low end 30 ft"),
        m("min oncoming gap time at pass end", fin(r.min_gap_s), "s", Target::AtLeast(CLEARANCE_MIN_S), "NCHRP 605 accepted clearance 1 to 3 s"),
        m("mean platoon length behind trucks", r.platoon_mean, "veh", Target::Info, "HCM 7th ed. ch. 15, 3 s follower rule"),
        m("max platoon length behind a truck", r.platoon_max as f32, "veh", Target::Info, "HCM 7th ed. ch. 15, 3 s follower rule"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_run_has_no_head_on_crash() {
        for seed in [1, 2, 3] {
            let r = simulate(seed, true, Preset::Realistic.params([]).unwrap());
            assert_eq!(r.head_on, 0, "seed {seed}: {r:?}");
        }
    }

    #[test]
    fn run_reports_every_metric() {
        let m = run(1, true);
        assert_eq!(m.len(), 9);
        assert!(m.iter().any(|x| x.name == "head-on crashes" && x.pass()));
    }
}
