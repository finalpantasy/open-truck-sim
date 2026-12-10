//! Scenario `onramp` (plan §1 complaint 1, §3.4 merging, §4 targets): a two-lane freeway with an on-ramp at
//! realistic demand, cars and trucks, then a lane drop (zipper) variant. Everything is measured from the
//! simulation's own events and fleet columns; no model parameter is touched (Preset::Realistic as shipped).

use crate::core::{LaneId, Rng, VehClass, NONE};
use crate::models::Registry;
use crate::params::Preset;
use crate::road::{self, MPH};
use crate::sim::{Config, Event, World};
use crate::stats::{safety_metrics, Metric, Recorder, Samples, Target};

/// 65 mph freeway limit (m/s).
const LIMIT: f32 = 65.0 * MPH;
/// Share of trucks in every feed (HCM-style heavy-vehicle mix of about 10-15 %).
const P_TRUCK: f32 = 0.15;
/// Mainline demand per lane (veh/h): the task brief's realistic freeway flow.
const MAIN_QH: f32 = 1500.0;
/// Window after a merge in which the new follower's deceleration is attributed to the merge (s); plan §4
/// complaint rule: "no AI vehicle decelerates harder than 3 m/s2 within 3 s of moving in front".
const WINDOW_S: f32 = 3.0;
/// Seconds ignored at the start so the road is full before measuring throughput.
const WARMUP_S: f32 = 40.0;

fn metric(name: &str, value: f32, unit: &'static str, target: Target, source: &'static str) -> Metric {
    Metric { name: name.to_string(), value, unit, target, source }
}

/// One Poisson-like entry point.
struct Feed {
    lane: LaneId,
    /// Arrivals per second.
    rate: f32,
    v_in: f32,
    pending: bool,
    spawned: u32,
}

/// Put a vehicle on the feed lane when there is room; false if the entry is blocked (the arrival waits).
fn try_spawn(w: &mut World, rng: &mut Rng, f: &Feed) -> bool {
    let class = if rng.chance(P_TRUCK) { VehClass::Truck } else { VehClass::Car };
    let s = 8.0;
    // Rearmost vehicle already on this lane: do not enter faster than it, and keep a gap.
    let mut v = f.v_in;
    let mut room = f32::INFINITY;
    let fl = &w.fleet;
    for j in 0..fl.high {
        if fl.alive(j) && fl.lane[j] == f.lane {
            let g = fl.s[j] - fl.length[j] - s;
            if g < room {
                room = g;
                v = f.v_in.min(fl.v[j] + 1.0);
            }
        }
    }
    if room < 6.0 + v * 1.3 {
        return false;
    }
    w.spawn(f.lane, s, v, class).is_some()
}

struct Tracked {
    id: u32,
    left: f32,
    peak: f32,
}

#[derive(Default)]
struct Out {
    rec: Option<Recorder>,
    merges: u32,
    merge_stops: u32,
    ramp_spawned: u32,
    ramp_unresolved: u32,
    truck_merges: u32,
    truck_ramp_unresolved: u32,
    /// Accepted gaps (s) by merger class [car, truck]: lag = to the vehicle behind, lead = to the one ahead.
    lag: [Option<Samples>; 2],
    lead: [Option<Samples>; 2],
    merge_decel: Option<Samples>,
    exits: u32,
    measured_s: f32,
}

/// Run one world. `ramp_qh` None: lane-drop road with three lanes and no ramp feed.
fn simulate(seed: u64, secs: f32, ramp_qh: Option<f32>, quick: bool) -> Out {
    let length = if quick { 1400.0 } else { 2400.0 };
    let (road, mut feeds, merge_lane) = match ramp_qh {
        Some(q) => {
            let r = road::onramp(2, length, LIMIT, 600.0, 300.0, 250.0);
            let ramp: LaneId = 2;
            let feeds = vec![
                Feed { lane: 0, rate: MAIN_QH / 3600.0, v_in: LIMIT * 0.9, pending: false, spawned: 0 },
                Feed { lane: 1, rate: MAIN_QH / 3600.0, v_in: LIMIT * 0.95, pending: false, spawned: 0 },
                Feed { lane: ramp, rate: q / 3600.0, v_in: 20.0, pending: false, spawned: 0 },
            ];
            (r, feeds, ramp)
        }
        None => {
            // Three lanes into two at 1000 m; every lane at mainline demand: 4500 veh/h against a
            // two-lane capacity of about 4000, so the zipper decides the throughput.
            let r = road::lane_drop(3, length, LIMIT, 1000.0, 200.0);
            let feeds = (0..3)
                .map(|l| Feed { lane: l, rate: MAIN_QH / 3600.0, v_in: LIMIT * 0.9, pending: false, spawned: 0 })
                .collect();
            (r, feeds, 0)
        }
    };
    let prm = Preset::Realistic.params([]).expect("realistic preset parses");
    let cfg = Config::default();
    let dt = cfg.dt;
    let mut w = World::with_params(road, 1024, seed, cfg, prm, &Registry::research()).expect("research models");
    let mut rng = Rng::new(seed ^ 0xA110_CA7E);
    let mut rec = Recorder::new();
    let mut out = Out { merge_decel: Some(Samples::with_capacity(4000)), ..Default::default() };
    for c in 0..2 {
        out.lag[c] = Some(Samples::with_capacity(4000));
        out.lead[c] = Some(Samples::with_capacity(4000));
    }
    let mut tracked: Vec<Tracked> = Vec::with_capacity(64);
    let mut alive_prev = vec![false; w.fleet.capacity()];
    let steps = (secs / dt) as usize;
    for step in 0..steps {
        for f in feeds.iter_mut() {
            if f.pending || rng.chance(f.rate * dt) {
                f.pending = !try_spawn(&mut w, &mut rng, f);
                if !f.pending {
                    f.spawned += 1;
                }
            }
        }
        for (i, a) in alive_prev.iter_mut().enumerate() {
            *a = w.fleet.alive(i);
        }
        w.step();
        rec.sample(&w);
        let measuring = w.t > WARMUP_S;
        for i in 0..w.fleet.high {
            if alive_prev[i] && !w.fleet.alive(i) && measuring {
                out.exits += 1;
            }
        }
        if measuring {
            out.measured_s += dt;
        }
        for k in 0..w.events.len() {
            match w.events[k] {
                Event::Merge { id, .. } => {
                    if !measuring {
                        continue;
                    }
                    let cls = w.fleet.class[id as usize] as usize;
                    out.merges += 1;
                    out.truck_merges += cls as u32;
                    let v = w.fleet.v[id as usize].max(1.0);
                    if let Some(l) = w.leader(id) {
                        out.lead[cls].as_mut().unwrap().push(l.gap / v);
                    }
                    if let Some(l) = w.follower(id) {
                        out.lag[cls].as_mut().unwrap().push(l.gap / l.v.max(1.0));
                        if tracked.len() < 64 {
                            tracked.push(Tracked { id: l.id, left: WINDOW_S, peak: 0.0 });
                        }
                    }
                }
                Event::MergeStop { .. } if measuring => out.merge_stops += 1,
                _ => {}
            }
        }
        let mut k = 0;
        while k < tracked.len() {
            let t = &mut tracked[k];
            if w.fleet.alive(t.id as usize) {
                t.peak = t.peak.max(-w.fleet.a[t.id as usize]);
            }
            t.left -= dt;
            if t.left <= 0.0 {
                out.merge_decel.as_mut().unwrap().push(t.peak);
                tracked.swap_remove(k);
            } else {
                k += 1;
            }
        }
        let _ = step;
    }
    if ramp_qh.is_some() {
        out.ramp_spawned = feeds[2].spawned;
        let fl = &w.fleet;
        for j in 0..fl.high {
            if fl.alive(j) && fl.lane[j] == merge_lane && fl.v[j] < 1.0 {
                out.ramp_unresolved += 1;
                out.truck_ramp_unresolved += fl.class[j] as u32;
            }
        }
    }
    let _ = NONE;
    out.rec = Some(rec);
    out
}

fn mean_or_nan(s: &Option<Samples>) -> f32 {
    s.as_ref().map_or(f32::NAN, |s| s.mean())
}

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let levels: &[f32] = if quick { &[600.0] } else { &[400.0, 600.0, 800.0] };
    let secs = if quick { 150.0 } else { 900.0 };
    let mut ms = Vec::new();
    let mut tot = Out::default();
    tot.merge_decel = Some(Samples::with_capacity(20_000));
    for c in 0..2 {
        tot.lag[c] = Some(Samples::with_capacity(20_000));
        tot.lead[c] = Some(Samples::with_capacity(20_000));
    }
    let mut rec_total = Recorder::new();
    for (k, &q) in levels.iter().enumerate() {
        let mut o = simulate(seed.wrapping_add(k as u64 * 101), secs, Some(q), quick);
        let resolved = (o.merges + o.ramp_unresolved).max(1) as f32;
        if levels.len() > 1 {
            ms.push(metric(
                &format!("merge success rate at ramp {q:.0} veh/h"),
                o.merges as f32 / resolved,
                "",
                Target::AtLeast(0.99),
                "task brief target 99 % (plan §4: at least 95 % within the ramp length)",
            ));
        }
        tot.merges += o.merges;
        tot.merge_stops += o.merge_stops;
        tot.ramp_spawned += o.ramp_spawned;
        tot.ramp_unresolved += o.ramp_unresolved;
        tot.truck_merges += o.truck_merges;
        tot.truck_ramp_unresolved += o.truck_ramp_unresolved;
        let r = o.rec.take().unwrap();
        rec_total.crashes += r.crashes;
        rec_total.ttc_lt15 += r.ttc_lt15;
        rec_total.veh_s += r.veh_s;
        rec_total.decel_gt3 += r.decel_gt3;
        for &x in &r.decel.buf {
            rec_total.decel.push(x);
        }
        for c in 0..2 {
            for (dst, src) in [(&mut tot.lag[c], &o.lag[c]), (&mut tot.lead[c], &o.lead[c])] {
                if let (Some(d), Some(s)) = (dst.as_mut(), src.as_ref()) {
                    for &x in &s.buf {
                        d.push(x);
                    }
                }
            }
        }
        if let (Some(d), Some(s)) = (tot.merge_decel.as_mut(), o.merge_decel.as_ref()) {
            for &x in &s.buf {
                d.push(x);
            }
        }
    }
    let resolved = (tot.merges + tot.ramp_unresolved).max(1) as f32;
    ms.push(metric(
        "merge success rate (ramp vehicles that merged)",
        tot.merges as f32 / resolved,
        "",
        Target::AtLeast(0.99),
        "task brief target 99 % (plan §4: at least 95 % within the ramp length)",
    ));
    let truck_resolved = (tot.truck_merges + tot.truck_ramp_unresolved).max(1) as f32;
    ms.push(metric(
        "truck merge success rate",
        tot.truck_merges as f32 / truck_resolved,
        "",
        Target::AtLeast(0.95),
        "plan §4: the truck finds a gap within the ramp length in at least 95 % of runs",
    ));
    ms.push(metric(
        "merges that stopped at the ramp end (share of ramp vehicles)",
        tot.merge_stops as f32 / tot.ramp_spawned.max(1) as f32,
        "",
        Target::AtMost(0.05),
        "plan §4 (95 % find a gap within the ramp length)",
    ));
    ms.push(metric("merges counted", tot.merges as f32, "", Target::Info, "reported only"));
    for (c, name) in [(0, "car"), (1, "truck")] {
        ms.push(metric(&format!("accepted lag gap, {name} merger (mean)"), mean_or_nan(&tot.lag[c]), "s", Target::Info, "reported only; HCM ramp merge critical gaps are 1-3 s"));
        ms.push(metric(&format!("accepted lead gap, {name} merger (mean)"), mean_or_nan(&tot.lead[c]), "s", Target::Info, "reported only"));
        let mut s = tot.lag[c].take().unwrap();
        ms.push(metric(&format!("accepted lag gap, {name} merger (10th percentile)"), s.percentile(0.10), "s", Target::Info, "reported only"));
    }
    let mut md = tot.merge_decel.take().unwrap();
    ms.push(metric("mainline follower peak decel within 3 s of a merge (mean)", md.mean(), "m/s2", Target::Info, "reported only"));
    ms.push(metric(
        "mainline follower peak decel within 3 s of a merge (95th percentile)",
        md.percentile(0.95),
        "m/s2",
        Target::AtMost(3.0),
        "plan §4 complaint rule: no AI decelerates harder than 3 m/s2 within 3 s of moving in front",
    ));
    ms.extend(safety_metrics(&mut rec_total));

    // Lane drop (zipper): three lanes into two.
    let mut z = simulate(seed.wrapping_add(7), secs, None, quick);
    let zr = z.rec.take().unwrap();
    let per_h = z.exits as f32 / z.measured_s.max(1.0) * 3600.0;
    ms.push(metric("lane drop throughput (3 lanes into 2, 4500 veh/h demand)", per_h, "veh/h", Target::Info, "reported only; HCM freeway capacity about 2200 pc/h/lane"));
    ms.push(metric("lane drop merges", z.merges as f32, "", Target::Info, "reported only"));
    ms.push(metric("lane drop merge stops", z.merge_stops as f32, "", Target::Info, "reported only"));
    ms.push(metric("lane drop crashes", zr.crashes as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
    ms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_run_reports_metrics_and_merges_happen() {
        let ms = run(1, true);
        let get = |n: &str| ms.iter().find(|m| m.name.starts_with(n)).unwrap_or_else(|| panic!("missing {n}")).value;
        assert!(get("merges counted") > 0.0);
        assert!(get("merge success rate").is_finite());
        assert!(get("lane drop throughput") > 0.0);
    }
}
