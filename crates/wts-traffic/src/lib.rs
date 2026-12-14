//! Life on the roads: traffic lights and simple AI traffic.
//!
//! - [`signals`]: the traffic lights around a spot, their programs and lenses;
//! - [`vehicles`]: the game's AI vehicle definitions;
//! - [`sim`]: the vehicles' driving, one fixed step at a time;
//! - [`Traffic`]: runs the steps as jobs and hands the frame the latest poses.
//!
//! `docs/traffic.md` has the method, what is read from the game and what has
//! no stock measurement.

pub mod aidrive;
pub mod attempt;
pub mod areas;
pub mod calm;
pub mod character;
pub mod conflict;
pub mod conflict_build;
pub mod density;
pub mod follow;
pub mod gate;
pub mod gather;
pub mod lane_change;
#[cfg(test)]
mod oracle_rows;
pub mod lane_rules;
mod access_rows;
pub mod life;
pub mod lanes;
pub mod lights;
pub mod lateral;
pub mod mix;
pub mod limits;
pub mod params;
pub mod signs;
pub mod point_list;
pub mod prefab_points;
pub mod pose;
pub mod road_end;
pub mod removal;
pub mod route;
pub mod signals;
pub mod sim;
pub mod spawn_check;
pub mod steer;
pub mod spawn_cond;
pub mod speed;
pub mod stops;
pub mod timers;
pub mod train_rules;
pub mod trains;
pub mod translated;
pub mod vehicles;
pub mod yield_room;
pub mod zones;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use wts_jobs::{Jobs, Priority};

use crate::signals::SignalSet;
use crate::sim::{MAX_VEHICLES, Player, Pose, Sim, Stats};

/// Seconds per simulation step.
pub const STEP: f64 = 1.0 / 30.0;
/// Steps one job runs at most (a frame longer than this slows traffic down instead).
const MAX_STEPS: u32 = 4;

struct Exchange {
    player: Player,
    steps_wanted: u32,
    hour: f32,
    new_signals: Option<Arc<SignalSet>>,
    new_conflicts: Option<Arc<conflict::ConflictMap>>,
    prev: [Pose; MAX_VEHICLES],
    cur: [Pose; MAX_VEHICLES],
    version: u64,
    time: f64,
    stats: Stats,
    jobs: u64,
    job_us_sum: u64,
    job_us_max: u64,
}

struct Shared {
    exchange: Mutex<Exchange>,
    sim: Mutex<Sim>,
    busy: AtomicBool,
}

/// What a run measured.
#[derive(Clone, Copy, Debug)]
pub struct Report {
    pub stats: Stats,
    /// Jobs run (each does one to four steps).
    pub jobs: u64,
    /// Wall time per step, microseconds.
    pub step_us_mean: f64,
    /// The slowest job, microseconds, and per step of it.
    pub job_us_max: u64,
}

/// The frame's side of traffic. [`Traffic::frame`] is wait-free apart from one
/// short lock (the job holds it only while it copies its poses in) and
/// allocates nothing itself; starting a step job goes through
/// `wts_jobs::Jobs::spawn_at`, which boxes the closure (one pointer) as every
/// job does.
pub struct Traffic {
    shared: Arc<Shared>,
    acc: f64,
    seen: u64,
    blend: f64,
    time: f64,
}

fn run(shared: &Shared) {
    wts_trace::zone!("traffic job");
    let (player, n, hour, new_signals, new_conflicts) = {
        let mut e = shared.exchange.lock().unwrap();
        (e.player, e.steps_wanted.clamp(1, MAX_STEPS), e.hour, e.new_signals.take(), e.new_conflicts.take())
    };
    let mut sim = shared.sim.lock().unwrap();
    if let Some(s) = new_signals {
        sim.set_signals(s);
    }
    if let Some(c) = new_conflicts {
        sim.set_conflicts(Some(c));
    }
    sim.set_hour(hour);
    let t0 = Instant::now();
    let mut poses = [Pose::default(); MAX_VEHICLES];
    let mut before = None;
    for k in 0..n {
        if k + 1 == n && k > 0 {
            before = Some(poses);
        }
        sim.step(STEP as f32, &player, &mut poses);
    }
    let us = t0.elapsed().as_micros() as u64;
    let mut e = shared.exchange.lock().unwrap();
    e.prev = before.unwrap_or(e.cur);
    e.cur = poses;
    e.version += 1;
    e.time = sim.time();
    e.stats = sim.stats;
    e.jobs += 1;
    e.job_us_sum += us;
    e.job_us_max = e.job_us_max.max(us);
    drop(e);
    shared.busy.store(false, Ordering::Release);
}

impl Traffic {
    pub fn new(sim: Sim) -> Traffic {
        let exchange = Exchange { player: Player::default(), steps_wanted: 0, hour: 12.0, new_signals: None, new_conflicts: None, prev: [Pose::default(); MAX_VEHICLES], cur: [Pose::default(); MAX_VEHICLES], version: 0, time: 0.0, stats: Stats::default(), jobs: 0, job_us_sum: 0, job_us_max: 0 };
        Traffic { shared: Arc::new(Shared { exchange: Mutex::new(exchange), sim: Mutex::new(sim), busy: AtomicBool::new(false) }), acc: 0.0, seen: 0, blend: 0.0, time: 0.0 }
    }

    /// The traffic clock the signals run on: the time of the latest finished step.
    pub fn time(&self) -> f64 {
        self.time
    }

    /// Gives the simulation the junction conflict map of the new area (after the player moved on).
    pub fn set_conflicts(&self, map: Option<Arc<conflict::ConflictMap>>) {
        self.shared.exchange.lock().unwrap().new_conflicts = map;
    }

    /// Gives the simulation a new set of signals (after the player moved on).
    pub fn set_signals(&self, signals: Arc<SignalSet>) {
        self.shared.exchange.lock().unwrap().new_signals = Some(signals);
    }

    /// Once per frame: leaves the player's state for the next step job, starts
    /// that job if steps are due and none is running, and writes the poses to
    /// draw (between the two latest steps) into `out`. Without a supplied game
    /// clock, density rules continue to use noon.
    pub fn frame(&mut self, jobs: &Jobs, dt: f64, player: Player, out: &mut [Pose; MAX_VEHICLES]) {
        self.frame_at_hour(jobs, dt, player, None, out);
    }

    /// Like [`Self::frame`], with the current game clock hour for the traffic
    /// density rules. `None` keeps the original noon default.
    pub fn frame_at_hour(&mut self, jobs: &Jobs, dt: f64, player: Player, hour: Option<f32>, out: &mut [Pose; MAX_VEHICLES]) {
        self.acc = (self.acc + dt).min(STEP * f64::from(MAX_STEPS));
        let start = self.acc >= STEP && !self.shared.busy.swap(true, Ordering::AcqRel);
        let (prev, cur, version) = {
            let mut e = self.shared.exchange.lock().unwrap();
            if start {
                let n = (self.acc / STEP) as u32;
                self.acc -= f64::from(n) * STEP;
                e.player = player;
                e.steps_wanted = n;
                e.hour = hour.unwrap_or(12.0);
            }
            self.time = e.time;
            (e.prev, e.cur, e.version)
        };
        if start {
            let shared = self.shared.clone();
            jobs.spawn_at(Priority::FrameCritical, "traffic step", move || run(&shared));
        }
        if version != self.seen {
            self.seen = version;
            self.blend = 0.0;
        } else {
            self.blend += dt;
        }
        let a = (self.blend / STEP).clamp(0.0, 1.0);
        for ((o, p), c) in out.iter_mut().zip(&prev).zip(&cur) {
            *o = *c;
            if p.alive && c.alive {
                for k in 0..3 {
                    o.position[k] = p.position[k] + (c.position[k] - p.position[k]) * a;
                    o.forward[k] = p.forward[k] + (c.forward[k] - p.forward[k]) * a as f32;
                }
                o.travelled = p.travelled + (c.travelled - p.travelled) * a as f32;
            }
        }
    }

    /// Waits for a running step to finish (end of a run).
    pub fn finish(&self) {
        while self.shared.busy.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
    }

    pub fn report(&self) -> Report {
        let e = self.shared.exchange.lock().unwrap();
        Report { stats: e.stats, jobs: e.jobs, step_us_mean: e.job_us_sum as f64 / e.stats.steps.max(1) as f64, job_us_max: e.job_us_max }
    }
}

#[cfg(test)]
mod clock_handoff_tests {
    use super::*;

    fn received_hour(hour: Option<f32>) -> f32 {
        let sim = Sim::new(Arc::new(wts_nav::Graph::default()), Arc::new(SignalSet::default()), vec![], 0, None);
        let mut traffic = Traffic::new(sim);
        let jobs = Jobs::new(1);
        let mut poses = [Pose::default(); MAX_VEHICLES];
        traffic.frame_at_hour(&jobs, STEP, Player::default(), hour, &mut poses);
        traffic.finish();
        let received = traffic.shared.sim.lock().unwrap().hour_for_test();
        jobs.shutdown();
        received
    }

    #[test]
    fn clock_hour_job_handoff_4_1() {
        // traffic-complete 4.1, s_car_u: at 03:00 (0.6, 32.5), 12:00 (0.6, 40), and 00:00 (0.2, 25).
        let rule = crate::density::Rule {
            name: "s_car_u".into(),
            truck: false,
            vtype: "car".into(),
            tags: String::new(),
            table: vec![[6.0, 1.0, 40.0], [12.0, 0.6, 40.0], [17.0, 1.0, 40.0], [0.0, 0.2, 25.0]],
            lanes: crate::density::LANES_DEFAULT,
            exclusive: false,
            ranged: false,
        };
        for (clock, expected_hour, expected) in [
            (Some(3.0), 3.0, (0.6, 32.5)),
            (Some(12.0), 12.0, (0.6, 40.0)),
            (Some(0.0), 0.0, (0.2, 25.0)),
            (None, 12.0, (0.6, 40.0)),
        ] {
            let hour = received_hour(clock);
            assert_eq!(hour, expected_hour, "clock input {clock:?}");
            let actual = rule.at(hour);
            assert!((actual.0 - expected.0).abs() < 1e-5, "hour {hour}: rate {}", actual.0);
            assert!((actual.1 - expected.1).abs() < 1e-4, "hour {hour}: limit {}", actual.1);
        }
    }
}
