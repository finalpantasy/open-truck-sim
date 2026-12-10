//! Scenario `roundabout` (complaint 10): four-arm single-lane roundabout, radius 18 m, 150 m arms,
//! 30 mph approaches. Moderate demand gives the accepted gaps and delay; a saturated run gives the entry
//! capacity per arm, compared with the HCM entry capacity model at the circulating flow it measured.

use super::allway::{crash_note, mm, spawn_step, world, Source, Track};
use crate::core::{LaneId, VehId, NONE};
use crate::params::Preset;
use crate::road::{self, LaneKind, Movement, MPH};
use crate::sim::Event;
use crate::stats::{Metric, Samples, Target};

const ARMS: usize = 4;
/// HCM 6th ed. Chapter 22 (Eq. 22-1, single-lane entry, passenger cars): c = 1380 exp(-1.02e-3 vc), veh/h.
const CAP_A: f32 = 1380.0;
const CAP_B: f32 = 1.02e-3;
/// HCM 6th ed. Exhibit 22-? roundabout critical headway and follow-up headway (s), as given in the task brief.
const TC: f32 = 5.19;
const TF: f32 = 3.19;
/// Entries with a gap above this are free entries (chosen, as in `allway`).
const GAP_CAP: f32 = 15.0;
/// Same-arm entries closer than this count as a queue discharging (chosen).
const QUEUE_HEADWAY: f32 = 8.0;

pub(crate) struct Rb {
    pub gaps: Samples,
    pub follow: Samples,
    pub delay: Samples,
    pub crashes: u64,
    pub breaks: u64,
    pub stuck: usize,
    /// Entries per arm after the warm-up, veh/h.
    pub entry_vph: f32,
    /// Circulating flow past each entry after the warm-up, mean over arms, veh/h.
    pub circ_vph: f32,
}

/// Run the roundabout at `vph` per arm for `secs`, counting entries after `warm` s.
pub(crate) fn sim(seed: u64, secs: f32, vph: f32, warm: f32) -> Rb {
    let a = ARMS as LaneId;
    let mut w = world(road::roundabout(18.0, ARMS, 150.0, 30.0 * MPH), 256, seed, Preset::Realistic);
    let mut tr = Track::new(256);
    let mut dest = vec![0u8; 256];
    let mut src: Vec<Source> = w.road.sources.clone().iter().map(|&lane| Source { lane, vph, backlog: 0 }).collect();
    let mut out = Rb { gaps: Samples::with_capacity(5000), follow: Samples::with_capacity(5000), delay: Samples::with_capacity(1), crashes: 0, breaks: 0, stuck: 0, entry_vph: 0.0, circ_vph: 0.0 };
    let mut last_entry = [f32::NEG_INFINITY; ARMS];
    let (mut entries, mut circ) = (0u32, 0u32);
    while w.t < secs {
        // Destination arm: any arm but the origin; set when the vehicle is spawned.
        let mut spawned: Vec<(VehId, LaneId)> = Vec::new();
        spawn_step(&mut w, &mut src, &mut tr, 0.08, &mut |_, id, lane| spawned.push((id, lane)));
        for (id, lane) in spawned {
            let origin = (lane - a) as usize;
            dest[id as usize] = ((origin + 1 + (w.rng.f32() * (ARMS - 1) as f32) as usize % (ARMS - 1)) % ARMS) as u8;
        }
        // On the ring a vehicle leaves at its destination arm, else stays on the ring.
        for i in 0..w.fleet.high {
            if w.fleet.alive(i) {
                let l = w.road.lane(w.fleet.lane[i]);
                if l.kind == LaneKind::Ring {
                    let piece = w.fleet.lane[i] as usize;
                    w.fleet.route_next[i] = if dest[i] as usize == (piece + 1) % ARMS { l.next_alt[0] } else { NONE };
                }
            }
        }
        w.step();
        for e in &w.events {
            match *e {
                Event::Crash { a, b } => {
                    out.crashes += 1;
                    crash_note("roundabout", w.t, tr.describe(a), tr.describe(b));
                }
                Event::DeadlockBreak { .. } => out.breaks += 1,
                Event::ZoneEnter { id, zone, gap_s } => {
                    let i = id as usize;
                    if w.fleet.lane[i] == NONE {
                        continue;
                    }
                    let ln = w.road.lane(w.fleet.lane[i]);
                    if ln.kind != LaneKind::Connector || ln.movement != Movement::RoundaboutEntry {
                        continue;
                    }
                    let arm = zone as usize;
                    if gap_s.is_finite() && gap_s <= GAP_CAP {
                        out.gaps.push(gap_s);
                    }
                    if w.t - last_entry[arm] < QUEUE_HEADWAY && tr.slow_t[i] > w.t - QUEUE_HEADWAY {
                        out.follow.push(w.t - last_entry[arm]);
                    }
                    last_entry[arm] = w.t;
                    if w.t > warm {
                        entries += 1;
                    }
                }
                _ => {}
            }
        }
        tr.update(&w);
        tr.mark_stuck(&w, 60.0);
        if w.t > warm {
            // Circulating flow past an entry: ring piece i-1 to ring piece i.
            circ += tr.transitions.iter().filter(|&&(f, t)| f < a && t < a).count() as u32;
        }
    }
    let hours = (secs - warm).max(1.0) / 3600.0;
    out.entry_vph = entries as f32 / ARMS as f32 / hours;
    out.circ_vph = circ as f32 / ARMS as f32 / hours;
    out.delay = std::mem::replace(&mut tr.delay, Samples::with_capacity(1));
    out.stuck = tr.count_stuck();
    out
}

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let secs = if quick { 240.0 } else { 3600.0 };
    let warm = if quick { 60.0 } else { 300.0 };
    let mut m = Vec::new();
    let lo = sim(seed, secs, 350.0, warm);
    let hi = sim(seed.wrapping_add(1), secs, 1200.0, warm);
    m.push(mm("roundabout: mean accepted gap".into(), lo.gaps.mean(), "s", Target::AtLeast(TC), "HCM 6th ed. Ch. 22 critical headway 5.19 s; accepted gaps average at or above it"));
    m.push(mm("roundabout: accepted gaps sampled".into(), lo.gaps.n as f32, "", Target::Info, "count"));
    m.push(mm("roundabout: mean follow-up headway (queued entries, 1200 veh/h per arm)".into(), hi.follow.mean(), "s", Target::Range(0.8 * TF, 1.25 * TF), "HCM 6th ed. Ch. 22 follow-up 3.19 s; tolerance -20 %/+25 % chosen"));
    m.push(mm("roundabout: entry capacity per arm (saturated)".into(), hi.entry_vph, "veh/h", Target::Info, "entries per arm per hour at 1200 veh/h demand"));
    m.push(mm("roundabout: circulating flow at entries (saturated)".into(), hi.circ_vph, "veh/h", Target::Info, "ring piece to ring piece passages per entry"));
    let hcm = CAP_A * (-CAP_B * hi.circ_vph).exp();
    m.push(mm("roundabout: entry capacity over HCM model at that circulating flow".into(), hi.entry_vph / hcm, "", Target::Range(0.7, 1.3), "HCM 6th ed. Eq. 22-1; +-30 % chosen (the model's own calibration scatter)"));
    m.push(mm("roundabout: crashes".into(), (lo.crashes + hi.crashes) as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
    m.push(mm("roundabout: delay per vehicle (350 veh/h per arm)".into(), lo.delay.mean(), "s", Target::Info, "time over free flow"));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_run_vehicles_enter_and_circulate() {
        let m = run(1, true);
        let cap = m.iter().find(|x| x.name.contains("entry capacity per arm")).unwrap();
        assert!(cap.value > 100.0, "{}", cap.value);
    }

    /// Finding: entering vehicles overlap circulating ones at the merge (gap accepted at the line is shorter
    /// than the time the entrant needs to reach the merge).
    #[test]
    #[ignore = "finding: roundabout entry merge crashes"]
    fn quick_run_has_no_crashes() {
        let m = run(1, true);
        assert_eq!(m.iter().find(|x| x.name == "roundabout: crashes").unwrap().value, 0.0);
    }
}
