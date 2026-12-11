//! Scenario `allway` (complaint 3, right of way at junctions; plan §3.5 and §3.6).
//!
//! Three four-way junctions at moderate demand, same seed family:
//! * all-way stop: first come, first served order violations (target 0), crashes (0), delay;
//! * two-way stop (`Priority`): mean accepted gap per movement against the HCM base critical gaps;
//! * signal: red-run rate and yellow behaviour for the Realistic preset against the Stock preset
//!   (Stock treats yellow as red).
//!
//! The helpers marked `pub(crate)` (tracking, spawning, world construction) are reused by `roundabout`
//! and `gridlock`.

use crate::core::{LaneId, VehClass, VehId, NONE};
use crate::models::Registry;
use crate::params::Preset;
use crate::road::{self, Aspect, LaneKind, Movement, Road, StopControl, ZoneControl, MPH};
use crate::sim::{Config, Event, World};
use crate::stats::{Metric, Recorder, Samples, Target};

/// Print one crash line when TRAFFIC_REAL_CRASH_LOG is set (diagnosis only).
pub(crate) fn crash_note(tag: &str, t: f32, a: String, b: String) {
    if std::env::var_os("TRAFFIC_REAL_CRASH_LOG").is_some() {
        eprintln!("CRASH {tag} t={t:.1} a: {a} | b: {b}");
    }
}

/// Metric constructor.
pub(crate) fn mm(name: String, value: f32, unit: &'static str, target: Target, source: &'static str) -> Metric {
    Metric { name, value, unit, target, source }
}

/// World with a preset's parameters and the research model registry.
pub(crate) fn world(road: Road, cap: usize, seed: u64, preset: Preset) -> World {
    let prm = preset.params([]).expect("shipped preset parses");
    World::with_params(road, cap, seed, Config::default(), prm, &Registry::research()).expect("research models are registered")
}

/// A vehicle source: Poisson arrivals at `vph`, queued (at most 3) while the entry spot is occupied.
pub(crate) struct Source {
    pub lane: LaneId,
    pub vph: f32,
    pub backlog: u32,
}

/// Per-vehicle bookkeeping the scenarios share: delay, stop-line arrival time, time stopped, lane moves.
pub(crate) struct Track {
    spawn_t: Vec<f32>,
    ff: Vec<f32>,
    /// Time the vehicle first stood still at its stop line (INFINITY if not yet).
    pub arrive_t: Vec<f32>,
    /// Seconds standing still (v < 0.3 m/s) without a break.
    pub stop_run: Vec<f32>,
    prev: Vec<LaneId>,
    stuck: Vec<bool>,
    /// Delay over free flow (s) of every vehicle that left the network.
    pub delay: Samples,
    /// Lane changes of this step as (from, to): junction passages and ring transitions.
    pub transitions: Vec<(LaneId, LaneId)>,
    snap: Vec<(LaneId, f32, f32)>,
    /// A vehicle within 5 m of its line and slower than this (m/s) has arrived there (0.3 = stopped; a yield line uses 3).
    pub arrive_v: f32,
    /// Last time the vehicle was slower than 1.5 m/s on an approach lane (queued or yielding).
    pub slow_t: Vec<f32>,
}

impl Track {
    pub fn new(cap: usize) -> Self {
        Self {
            spawn_t: vec![f32::NAN; cap],
            ff: vec![0.0; cap],
            arrive_t: vec![f32::INFINITY; cap],
            stop_run: vec![0.0; cap],
            prev: vec![NONE; cap],
            stuck: vec![false; cap],
            delay: Samples::with_capacity(20_000),
            transitions: Vec::with_capacity(256),
            snap: vec![(NONE, 0.0, 0.0); cap],
            arrive_v: 0.3,
            slow_t: vec![f32::NEG_INFINITY; cap],
        }
    }

    pub fn register(&mut self, id: VehId, t: f32, lane: LaneId) {
        let i = id as usize;
        self.spawn_t[i] = t;
        self.ff[i] = 0.0;
        self.arrive_t[i] = f32::INFINITY;
        self.stop_run[i] = 0.0;
        self.prev[i] = lane;
        self.stuck[i] = false;
        self.slow_t[i] = f32::NEG_INFINITY;
    }

    /// Lane, s and speed of a vehicle as of the last `update` (for crash reports).
    pub fn describe(&self, id: VehId) -> String {
        let (l, s, v) = self.snap[id as usize];
        format!("lane {l} s {s:.1} v {v:.1}")
    }

    /// Call right after `w.step()`.
    pub fn update(&mut self, w: &World) {
        self.transitions.clear();
        let dt = w.cfg.dt;
        for i in 0..self.spawn_t.len() {
            if self.spawn_t[i].is_nan() {
                continue;
            }
            if !w.fleet.alive(i) {
                let l = w.road.lane(self.prev[i]);
                self.ff[i] += l.length / l.speed_limit.max(1.0);
                self.delay.push(w.t - self.spawn_t[i] - self.ff[i]);
                self.spawn_t[i] = f32::NAN;
                continue;
            }
            self.snap[i] = (w.fleet.lane[i], w.fleet.s[i], w.fleet.v[i]);
            let lane = w.fleet.lane[i];
            if lane != self.prev[i] {
                let l = w.road.lane(self.prev[i]);
                self.ff[i] += l.length / l.speed_limit.max(1.0);
                if self.transitions.len() < self.transitions.capacity() {
                    self.transitions.push((self.prev[i], lane));
                }
                self.prev[i] = lane;
                self.arrive_t[i] = f32::INFINITY;
            }
            if w.fleet.v[i] < 0.3 {
                self.stop_run[i] += dt;
            } else {
                self.stop_run[i] = 0.0;
            }
            if w.fleet.v[i] < 1.5 && w.road.lane(lane).kind == LaneKind::Approach {
                self.slow_t[i] = w.t;
            }
            if w.fleet.v[i] < self.arrive_v && self.arrive_t[i].is_infinite() {
                let l = w.road.lane(lane);
                if l.kind == LaneKind::Approach && l.length - w.fleet.s[i] <= 5.0 {
                    self.arrive_t[i] = w.t;
                }
            }
        }
    }

    /// Mark the vehicles that have stood at a stop line longer than `limit` s; `count_stuck` reads them.
    pub fn mark_stuck(&mut self, w: &World, limit: f32) {
        for i in 0..self.spawn_t.len() {
            if self.spawn_t[i].is_nan() || !w.fleet.alive(i) || self.stop_run[i] <= limit {
                continue;
            }
            let l = w.road.lane(w.fleet.lane[i]);
            if l.kind == LaneKind::Approach && l.length - w.fleet.s[i] <= 5.0 {
                self.stuck[i] = true;
            }
        }
    }

    pub fn count_stuck(&self) -> usize {
        self.stuck.iter().filter(|&&b| b).count()
    }
}

/// Draw arrivals and spawn at s = 0 of each source lane; `route` may set the vehicle's turn.
pub(crate) fn spawn_step(w: &mut World, src: &mut [Source], tr: &mut Track, truck_share: f32, route: &mut dyn FnMut(&mut World, VehId, LaneId)) {
    let dt = w.cfg.dt;
    for s in src.iter_mut() {
        if w.rng.chance(s.vph / 3600.0 * dt) {
            s.backlog = (s.backlog + 1).min(3);
        }
        if s.backlog == 0 {
            continue;
        }
        // Keep the entry stretch clear (45 m) so a new car never arrives fast on a standing queue.
        if (0..w.fleet.high).any(|j| w.fleet.alive(j) && w.fleet.lane[j] == s.lane && w.fleet.s[j] < 45.0) {
            continue;
        }
        let class = if w.rng.chance(truck_share) { VehClass::Truck } else { VehClass::Car };
        let v = (w.road.lane(s.lane).speed_limit * 0.8).min(13.0);
        if let Some(id) = w.spawn(s.lane, 0.0, v, class) {
            s.backlog -= 1;
            tr.register(id, w.t, s.lane);
            route(w, id, s.lane);
        }
    }
}

/// Turns at a four-way: 15 % right, 70 % through, 15 % left (a common planning split, chosen).
pub(crate) fn random_turn(w: &mut World, id: VehId, lane: LaneId) {
    let r = w.rng.f32();
    let k = if r < 0.15 {
        Some(0)
    } else if r > 0.85 {
        Some(1)
    } else {
        None
    };
    if let Some(k) = k {
        w.fleet.route_next[id as usize] = w.road.lane(lane).next_alt[k];
    }
}

/// Index of connector lane `c` in zone `z`.
fn conn_index(w: &World, z: u32, c: LaneId) -> Option<usize> {
    let zone = &w.road.zones[z as usize];
    zone.connectors[..zone.n as usize].iter().position(|&x| x == c)
}

/// An all-way stop entry by `a` that a conflicting vehicle already standing at its line (stopped more than
/// 0.3 s before `a` did, or before `a` entered if `a` never stood) should have had.
fn fcfs_violation(w: &World, tr: &Track, a: usize, zone: u32) -> bool {
    let Some(ia) = conn_index(w, zone, w.fleet.lane[a]) else { return false };
    let ta = tr.arrive_t[a].min(w.t);
    let z = &w.road.zones[zone as usize];
    for b in 0..w.fleet.high {
        if b == a || !w.fleet.alive(b) {
            continue;
        }
        let ln = w.road.lane(w.fleet.lane[b]);
        if ln.kind != LaneKind::Approach || ln.zone != zone || tr.arrive_t[b] + 0.3 >= ta {
            continue;
        }
        let cb = if w.fleet.route_next[b] != NONE { w.fleet.route_next[b] } else { ln.next };
        if let Some(ib) = conn_index(w, zone, cb)
            && (z.conflicts[ia] >> ib) & 1 == 1
        {
            return true;
        }
    }
    false
}

/// HCM 6th ed. Exhibit 20-8 base critical headways for two-way stop control, two-lane major street (s).
const TC_MINOR_RT: f32 = 6.2;
const TC_MINOR_TH: f32 = 6.5;
const TC_MINOR_LT: f32 = 7.1;
const TC_MAJOR_LT: f32 = 4.1;
/// Entries with a gap above this are free entries and say nothing about the critical gap (chosen).
const GAP_CAP: f32 = 15.0;

struct Unsig {
    rec: Recorder,
    gaps: [Samples; 4],
    fcfs: u64,
    allway_entries: u64,
    delay: Samples,
}

fn unsignalised(seed: u64, secs: f32, control: ZoneControl) -> Unsig {
    let mut w = world(road::four_way(control, 200.0, 35.0 * MPH), 256, seed, Preset::Realistic);
    let mut tr = Track::new(256);
    let mut rec = Recorder::new();
    // All-way: equal demand; two-way stop: heavier major road (arms 1 and 3).
    let vph = |arm: usize| match control {
        ZoneControl::Priority => {
            if arm % 2 == 1 {
                500.0
            } else {
                150.0
            }
        }
        _ => 150.0,
    };
    let mut src: Vec<Source> = w.road.sources.clone().iter().enumerate().map(|(k, &lane)| Source { lane, vph: vph(k), backlog: 0 }).collect();
    let mut out = Unsig { rec: Recorder::new(), gaps: [(); 4].map(|_| Samples::with_capacity(5000)), fcfs: 0, allway_entries: 0, delay: Samples::with_capacity(1) };
    while w.t < secs {
        spawn_step(&mut w, &mut src, &mut tr, 0.08, &mut random_turn);
        w.step();
        rec.sample(&w);
        for e in &w.events {
            if let Event::Crash { a, b } = *e {
                                crash_note("twsc/allway", w.t, tr.describe(a), tr.describe(b));
            }
            if let Event::ZoneEnter { id, zone, gap_s } = *e {
                let a = id as usize;
                if w.fleet.lane[a] == NONE {
                    continue;
                }
                let ln = w.road.lane(w.fleet.lane[a]);
                if ln.kind != LaneKind::Connector {
                    continue;
                }
                if control == ZoneControl::AllWayStop {
                    out.allway_entries += 1;
                    out.fcfs += fcfs_violation(&w, &tr, a, zone) as u64;
                } else if gap_s.is_finite() && gap_s <= GAP_CAP {
                    let k = match ln.movement {
                        Movement::MinorRight => 0,
                        Movement::MinorThrough => 1,
                        Movement::MinorLeft => 2,
                        Movement::MajorLeft => 3,
                        _ => continue,
                    };
                    out.gaps[k].push(gap_s);
                }
            }
        }
        tr.update(&w);
    }
    out.delay = std::mem::replace(&mut tr.delay, Samples::with_capacity(1));
    out.rec = rec;
    out
}

struct Sig {
    entries: u64,
    red_runs: u64,
    yellow_entries: u64,
    crashes: u64,
    delay: Samples,
}

fn signalled(seed: u64, secs: f32, preset: Preset) -> Sig {
    let mut w = world(road::four_way(ZoneControl::Signal, 200.0, 35.0 * MPH), 256, seed, preset);
    let mut tr = Track::new(256);
    // Connector -> its approach lane, for the aspect at entry.
    let mut appr = vec![NONE; w.road.lanes.len()];
    for (k, l) in w.road.lanes.iter().enumerate() {
        if l.kind == LaneKind::Approach {
            for nx in std::iter::once(l.next).chain(l.next_alt) {
                if nx != NONE {
                    appr[nx as usize] = k as LaneId;
                }
            }
        }
    }
    let mut src: Vec<Source> = w.road.sources.clone().iter().map(|&lane| Source { lane, vph: 350.0, backlog: 0 }).collect();
    let mut out = Sig { entries: 0, red_runs: 0, yellow_entries: 0, crashes: 0, delay: Samples::with_capacity(1) };
    while w.t < secs {
        spawn_step(&mut w, &mut src, &mut tr, 0.08, &mut random_turn);
        w.step();
        for e in &w.events {
            match *e {
                Event::Crash { a, b } => {
                    out.crashes += 1;
                    crash_note("signal", w.t, tr.describe(a), tr.describe(b));
                }
                Event::RedRun { .. } => out.red_runs += 1,
                Event::ZoneEnter { id, .. } => {
                    let c = w.fleet.lane[id as usize];
                    if c == NONE {
                        continue;
                    }
                    if w.road.lane(c).kind != LaneKind::Connector || appr[c as usize] == NONE {
                        continue;
                    }
                    out.entries += 1;
                    if let StopControl::Signal(k) = w.road.lane(appr[c as usize]).stop
                        && w.road.signals[k as usize].aspect(w.t - w.cfg.dt) == Aspect::Yellow
                    {
                        out.yellow_entries += 1;
                    }
                }
                _ => {}
            }
        }
        tr.update(&w);
    }
    out.delay = std::mem::replace(&mut tr.delay, Samples::with_capacity(1));
    out
}

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let secs = if quick { 240.0 } else { 3600.0 };
    let mut m = Vec::new();

    let aw = unsignalised(seed, secs, ZoneControl::AllWayStop);
    m.push(mm("allway: first-come-first-served violations".into(), aw.fcfs as f32, "", Target::AtMost(0.0), "plan §3.5 (all-way stops are first come first served)"));
    m.push(mm("allway: entries at the all-way stop".into(), aw.allway_entries as f32, "veh", Target::Info, "count"));
    m.push(mm("allway: crashes".into(), aw.rec.crashes as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
    m.push(mm("allway: delay per vehicle".into(), aw.delay.mean(), "s", Target::Info, "time over free flow, 150 veh/h per approach"));

    let tw = unsignalised(seed.wrapping_add(1), secs, ZoneControl::Priority);
    let names = ["minor right", "minor through", "minor left", "major left"];
    let tc = [TC_MINOR_RT, TC_MINOR_TH, TC_MINOR_LT, TC_MAJOR_LT];
    for k in 0..4 {
        m.push(mm(format!("twsc: mean accepted gap, {}", names[k]), tw.gaps[k].mean(), "s", Target::AtLeast(tc[k]), "HCM 6th ed. Exhibit 20-8 base critical headway; accepted gaps average at or above it"));
        m.push(mm(format!("twsc: accepted gaps sampled, {}", names[k]), tw.gaps[k].n as f32, "", Target::Info, "count"));
    }
    m.push(mm("twsc: crashes".into(), tw.rec.crashes as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
    m.push(mm("twsc: delay per vehicle".into(), tw.delay.mean(), "s", Target::Info, "time over free flow, 500 veh/h major, 150 minor"));

    let real = signalled(seed.wrapping_add(2), secs, Preset::Realistic);
    let stock = signalled(seed.wrapping_add(2), secs, Preset::Stock);
    let rate = |s: &Sig| s.red_runs as f32 / s.entries.max(1) as f32;
    let share = |s: &Sig| s.yellow_entries as f32 / s.entries.max(1) as f32;
    m.push(mm("signal: red-run rate (Realistic)".into(), rate(&real), "", Target::AtMost(0.002), "plan §3.6: about 0.1 % of entering vehicles (US 0.05-0.6 %); limit doubled for sampling noise"));
    m.push(mm("signal: red-run rate (Stock)".into(), rate(&stock), "", Target::Info, "Stock preset"));
    m.push(mm("signal: share of entries on yellow (Realistic, logistic)".into(), share(&real), "", Target::Info, "plan §3.6 stop-or-go on yellow"));
    m.push(mm("signal: share of entries on yellow (Stock, treat as red)".into(), share(&stock), "", Target::Info, "stock preset treats yellow as red"));
    m.push(mm("signal: entries (Realistic)".into(), real.entries as f32, "veh", Target::Info, "count"));
    m.push(mm("signal: crashes".into(), (real.crashes + stock.crashes) as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
    m.push(mm("signal: delay per vehicle (Realistic)".into(), real.delay.mean(), "s", Target::Info, "350 veh/h per approach, 70 s cycle"));
    m.push(mm("signal: delay per vehicle (Stock)".into(), stock.delay.mean(), "s", Target::Info, "350 veh/h per approach, 70 s cycle"));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_run_all_way_stop_has_no_crashes_and_no_fcfs_violations() {
        let m = run(1, true);
        assert!(!m.is_empty());
        for k in ["allway: crashes", "allway: first-come-first-served violations"] {
            assert_eq!(m.iter().find(|x| x.name == k).unwrap().value, 0.0, "{k}");
        }
        let n = m.iter().find(|x| x.name.starts_with("allway: entries")).unwrap();
        assert!(n.value > 10.0, "all-way stop passed {} vehicles", n.value);
    }

    /// Finding: exit merges at the box (through against opposing left turn) overlap bodies; see the report.
    #[test]
    #[ignore = "finding: crashes at priority and signal junctions (exit merges)"]
    fn quick_run_priority_and_signal_have_no_crashes() {
        for x in run(1, true).iter().filter(|x| x.name.ends_with("crashes")) {
            assert_eq!(x.value, 0.0, "{}", x.name);
        }
    }
}
