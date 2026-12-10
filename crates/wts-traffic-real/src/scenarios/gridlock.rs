//! Scenario `gridlock` (complaint 5): wait-for cycles at junctions and the deadlock breaker (plan §3.5, §3.8).
//!
//! * `forced`: a four-way whose arms hold one car each and whose exits lead straight back into the arms
//!   (a closed loop with no outbound lanes; the 1 m connectors leave no room for a car in the box), so every head vehicle waits for another head vehicle to clear
//!   the box exit: a wait-for cycle by construction. Run under all-way stop and under two-way stop.
//! * `overload`: a normal four-way (all-way stop) and the roundabout at demand far over capacity; a cycle
//!   there is a finding, not a given.
//!
//! Throughput after recovery is zone entries per minute from the first break to the end of the run.

use super::allway::{mm, random_turn, spawn_step, world, Source, Track};
use crate::core::{LaneId, VehClass, NONE};
use crate::params::Preset;
use crate::road::{self, LaneKind, ZoneControl, MPH};
use crate::sim::{Config, Event};
use crate::stats::{Metric, Target};

/// A vehicle standing at a stop line this long (s) after recovery counts as stuck (task brief).
const STUCK_S: f32 = 60.0;
/// Margin over the deadlock timeout for the cycle to be found and the vehicle to get going (s, chosen).
const BREAK_MARGIN_S: f32 = 5.0;

struct Out {
    breaks: u64,
    cycles: u64,
    /// Longest time from a cycle forming to its break (s); NaN if none was broken.
    max_break_s: f32,
    stuck: usize,
    crashes: u64,
    /// Zone entries per minute after the first break (NaN if no break).
    after_per_min: f32,
    entries: u64,
}

fn forced(seed: u64, secs: f32, control: ZoneControl) -> Out {
    let mut r = road::four_way(control, 9.0, 35.0 * MPH);
    // Exits lead back into the approach of the same arm: outbound lane 4 + k -> approach k.
    for c in 8..20 {
        let o = r.lanes[c].next;
        r.lanes[c].next = o - 4;
        r.lanes[c].length = 1.0;
    }
    let mut w = world(r, 16, seed, Preset::Realistic);
    let mut tr = Track::new(16);
    for lane in 0..4 as LaneId {
        let id = w.spawn(lane, 8.0, 0.0, VehClass::Car).expect("spawn at a stop line");
        tr.register(id, w.t, lane);
    }
    drive(&mut w, &mut tr, secs, None)
}

fn overload_four_way(seed: u64, secs: f32) -> Out {
    let mut w = world(road::four_way(ZoneControl::AllWayStop, 200.0, 35.0 * MPH), 256, seed, Preset::Realistic);
    let mut tr = Track::new(256);
    let mut src: Vec<Source> = w.road.sources.clone().iter().map(|&lane| Source { lane, vph: 1500.0, backlog: 0 }).collect();
    drive(&mut w, &mut tr, secs, Some(&mut src))
}

fn drive(w: &mut crate::sim::World, tr: &mut Track, secs: f32, mut src: Option<&mut [Source]>) -> Out {
    let mut o = Out { breaks: 0, cycles: 0, max_break_s: f32::NAN, stuck: 0, crashes: 0, after_per_min: f32::NAN, entries: 0 };
    let (mut prev_c, mut cycle_start, mut first_break, mut after) = (0.0f32, 0.0f32, f32::INFINITY, 0u64);
    while w.t < secs {
        if let Some(s) = src.as_deref_mut() {
            spawn_step(w, s, tr, 0.08, &mut random_turn);
        }
        w.step();
        let c = w.breaker.cycle_t;
        if c > 0.0 && prev_c == 0.0 {
            o.cycles += 1;
            cycle_start = w.t - c;
        }
        prev_c = c;
        for e in &w.events {
            match *e {
                Event::Crash { a, b } => {
                    o.crashes += 1;
                    super::allway::crash_note("gridlock", w.t, tr.describe(a), tr.describe(b));
                }
                Event::DeadlockBreak { .. } => {
                    o.breaks += 1;
                    first_break = first_break.min(w.t);
                    let d = w.t - cycle_start;
                    o.max_break_s = if o.max_break_s.is_nan() { d } else { o.max_break_s.max(d) };
                }
                Event::ZoneEnter { id, .. } => {
                    let l = w.fleet.lane[id as usize];
                    if l != NONE && w.road.lane(l).kind == LaneKind::Connector {
                        o.entries += 1;
                        if w.t >= first_break {
                            after += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        tr.update(w);
        // Stuck counts only once recovery has had its chance (the first break plus the stuck limit's start),
        // or from the start when nothing ever deadlocked.
        if first_break.is_infinite() || w.t > first_break {
            tr.mark_stuck(w, STUCK_S);
        }
    }
    o.stuck = tr.count_stuck();
    if first_break.is_finite() && secs > first_break {
        o.after_per_min = after as f32 / ((secs - first_break) / 60.0);
    }
    o
}

fn report(m: &mut Vec<Metric>, tag: &str, o: &Out, forced: bool) {
    let timeout = Config::default().deadlock_timeout_s;
    let must = |t: Target| if forced { t } else { Target::Info };
    m.push(mm(format!("gridlock {tag}: wait-for cycles formed"), o.cycles as f32, "", Target::Info, "count of 0 to positive transitions of the breaker's cycle timer"));
    m.push(mm(format!("gridlock {tag}: deadlocks broken (DeadlockBreak)"), o.breaks as f32, "", must(Target::AtLeast(1.0)), "plan §3.5: a deadlock breaker gives way after a timeout"));
    let t = if forced || !o.max_break_s.is_nan() { o.max_break_s } else { 0.0 };
    m.push(mm(format!("gridlock {tag}: longest time from cycle to break"), t, "s", Target::AtMost(timeout + BREAK_MARGIN_S), "plan §3.5: deadlock_timeout (20 s) plus a 5 s margin"));
    m.push(mm(format!("gridlock {tag}: vehicles stuck over 60 s at a line after recovery"), o.stuck as f32, "", Target::AtMost(0.0), "plan §3.8 and §4 soak: no stuck cars"));
    let thr = if forced || !o.after_per_min.is_nan() { o.after_per_min } else { 0.0 };
    m.push(mm(format!("gridlock {tag}: throughput after recovery"), thr, "entries/min", must(Target::AtLeast(1.0)), "plan §3.8: traffic resumes after a break (any flow of 1/min or more)"));
    m.push(mm(format!("gridlock {tag}: crashes"), o.crashes as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
}

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let secs = if quick { 150.0 } else { 600.0 };
    let mut m = Vec::new();
    report(&mut m, "forced loop, all-way stop", &forced(seed, secs, ZoneControl::AllWayStop), true);
    report(&mut m, "forced loop, two-way stop", &forced(seed, secs, ZoneControl::Priority), true);
    let ov = overload_four_way(seed, secs);
    report(&mut m, "1500 veh/h per arm, all-way stop", &ov, false);
    let rb = super::roundabout::sim(seed, secs, 2000.0, 0.0);
    m.push(mm("gridlock roundabout 2000 veh/h per arm: deadlocks broken (DeadlockBreak)".into(), rb.breaks as f32, "", Target::Info, "count"));
    m.push(mm("gridlock roundabout 2000 veh/h per arm: vehicles stuck over 60 s at a line".into(), rb.stuck as f32, "", Target::AtMost(0.0), "plan §3.8 and §4 soak: no stuck cars"));
    m.push(mm("gridlock roundabout 2000 veh/h per arm: crashes".into(), rb.crashes as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
    m.push(mm("gridlock roundabout 2000 veh/h per arm: entries per arm".into(), rb.entry_vph, "veh/h", Target::Info, "throughput under overload"));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forced_gridlock_is_broken_with_no_crash() {
        let m = run(1, true);
        let get = |k: &str| m.iter().find(|x| x.name.contains(k)).unwrap_or_else(|| panic!("{k}")).value;
        assert!(get("forced loop, all-way stop: deadlocks broken") >= 1.0);
        assert!(get("forced loop, two-way stop: deadlocks broken") >= 1.0);
        for x in &m {
            if x.name.ends_with("crashes") && !x.name.contains("roundabout") {
                assert_eq!(x.value, 0.0, "{}", x.name);
            }
        }
    }
}
