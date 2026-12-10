//! The step: ties the models together over the struct-of-arrays fleet. Order per step:
//! rebuild the lane index, then for each vehicle (reading the previous state only) find leaders and
//! compute following, junction, merge, lane-change and overtaking decisions, then integrate all at
//! once (ballistic update), move vehicles across lane ends, detect overlaps, run recovery.
//!
//! Every per-vehicle column this file needs is allocated in `with_params`; `step` never allocates
//! (events go into a fixed-capacity log and are dropped past `EVENT_CAP`).
//!
//! Two-lane passing: a passing vehicle keeps its home lane and `s` in the fleet and is flagged as being
//! on the opposite side (`World::opp`). Vehicles on the home lane do not see it; it sees only other
//! passers ahead; head-on contact with oncoming traffic is checked by mapping its body onto the
//! oncoming lane (`s_on = oncoming_offset - s`). This keeps every lane's index one-directional.
//!
//! WORKER: sim. Keep the public signatures; add fields, private helpers and tests freely.

use crate::avoid::{self, Avoid};
use crate::conflict::{self, AllWayStop, DeadlockBreaker, YellowChoice};
use crate::core::{
    flag, Fleet, LaneId, LaneIndex, Neighbor, Rng, Signal, Spawn, VehClass, VehId, CAR_LENGTH, CAR_MASS, CAR_POWER,
    NONE, TRUCK_LENGTH, TRUCK_MASS, TRUCK_POWER,
};
use crate::fault::{self, Contact, FaultLog, Party};
use crate::driver::{self, EventKind, SignalTiming};
use crate::idm::{self, Ego};
use crate::merge::{self, Courtesy, MergeAction, MergeView};
use crate::mobil::{self, LcDecision, LcInput, Reservation, Reservations};
use crate::models::{Models, Registry};
use crate::overtake::{self, PassState, PassView};
use crate::params::Params;
use crate::recover::{self, Recovery, STUCK_SPEED};
use crate::road::{Aspect, LaneKind, Movement, Road, StopControl, ZoneControl};

/// Leader and stop-line look-ahead (m). A stop from 31 m/s (70 mph) at the IDM comfortable 2 m/s²
/// needs about 240 m including the approach, the IDM interaction term already brakes early from 200 m.
const LOOK_AHEAD: f32 = 200.0;
/// Follower look-back (m): MOBIL safety needs the follower within a few seconds at freeway speed.
const LOOK_BACK: f32 = 150.0;
/// Most lanes walked when continuing a scan across lane ends.
const MAX_HOPS: usize = 8;
/// A new braking demand this much (m/s²) below the previous one starts a reaction delay (plan §3.2).
const REACT_JUMP: f32 = 1.0;
/// Leader deceleration (m/s², positive) above which the event counts as unexpected rather than
/// expected (Green 2000: hard braking of the car ahead is the "unexpected but common" case).
const UNEXPECTED_DECEL: f32 = 3.0;
/// STOP sign: a full stop is below this speed (m/s) within `STOP_ZONE` of the line (MUTCD 2B.05:
/// stop at the line; 0.3 m/s is the usual detector threshold for "stopped").
const STOP_V: f32 = 0.3;
/// Yield / roundabout entry: "near stop" speed (m/s) before the gap check (HCM gap acceptance is
/// measured from the yield line; drivers creep at walking pace).
const YIELD_V: f32 = 3.0;
const STOP_ZONE: f32 = 5.0;
/// Major-road lefts and permissive signal lefts check the gap while rolling within this distance (m).
const ROLL_ZONE: f32 = 30.0;
/// Speed floor (m/s) when turning a distance into a time to the crossing.
const GAP_V_MIN: f32 = 0.5;
/// Turn signal shown 1-3 s before a signalled change (plan §3.3, Gothenburg signalling study); a change
/// still unsafe after `SIGNAL_GIVE_UP` s is dropped.
const SIGNAL_MIN: f32 = 1.0;
const SIGNAL_MAX: f32 = 3.0;
const SIGNAL_GIVE_UP: f32 = 8.0;
/// Reservation lifetime, refreshed every step while signalling (plan §3.3: followers within about 3 s).
const RES_T: f32 = 3.0;
/// A stopped queue in the exit lane blocks the box below this speed (m/s).
const QUEUE_V: f32 = 2.0;
/// A red-runner decides on the red only when it would reach the line within this time (s).
const RED_DECIDE_T: f32 = 2.0;
/// Passing: speed deficit (m/s) and leader range (m) that count as being held up.
const SLOW_DV: f32 = 2.0;
const SLOW_GAP: f32 = 100.0;
/// Merge courtesy considers mergers projected up to this far ahead (m).
const COURTESY_RANGE: f32 = 150.0;

#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Fixed step (s).
    pub dt: f32,
    /// MOBIL keep-right bias (m/s²); US allows passing on the right, so small.
    pub keep_side_bias: f32,
    pub deadlock_timeout_s: f32,
    /// Seconds stuck before recovery acts.
    pub stuck_timeout_s: f32,
    /// Honour turn-signal reservations of other vehicles (the player's truck included).
    pub honour_signals: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { dt: 0.1, keep_side_bias: 0.1, deadlock_timeout_s: 20.0, stuck_timeout_s: 60.0, honour_signals: true }
    }
}

/// Things that happened in the last step, for the stats recorder. Fixed-capacity log, cleared each step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    LaneChange { id: VehId, from: LaneId, to: LaneId, signalled: bool },
    Merge { id: VehId, dist_to_end: f32 },
    /// A merging vehicle had to stop at the end of its acceleration lane.
    MergeStop { id: VehId },
    /// Bodies overlap (AI-AI or with the player).
    Crash { a: VehId, b: VehId },
    /// Entered a junction zone on red.
    RedRun { id: VehId },
    /// Entered a junction zone; gap it accepted (s), INFINITY if none needed.
    ZoneEnter { id: VehId, zone: u32, gap_s: f32 },
    /// Deadlock breaker released a vehicle.
    DeadlockBreak { id: VehId },
    Removed { id: VehId, stuck: bool },
    Revived { id: VehId },
    PassStart { id: VehId },
    PassAbort { id: VehId },
    PassDone { id: VehId },
}

pub const EVENT_CAP: usize = 4096;
/// Player contacts kept in `World::faults`.
pub const FAULT_CAP: usize = 256;

/// How a vehicle may enter at the end of its approach lane.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Entry {
    Go,
    /// Full stop, then gap acceptance (two-way stop, minor movements).
    Stop,
    /// Near stop, then gap acceptance (yield, roundabout entry, uncontrolled minor movement).
    Yield,
    /// Gap acceptance while rolling (major-road left, permissive signal left).
    Rolling,
    /// All-way stop: full stop, first come first served.
    AllWay,
}

pub struct World {
    pub cfg: Config,
    pub prm: Params,
    pub models: Models,
    pub road: Road,
    pub fleet: Fleet,
    pub index: LaneIndex,
    pub res: Reservations,
    /// One per zone (used by all-way stops).
    pub aws: Vec<AllWayStop>,
    pub breaker: DeadlockBreaker,
    pub rng: Rng,
    pub t: f32,
    pub events: Vec<Event>,
    /// Scratch: accelerations computed this step before integration.
    pub scratch_a: Vec<f32>,
    /// Two-lane passing state per vehicle.
    pub pass_state: Vec<PassState>,
    /// On the opposite side of a two-lane road (passing); see the module doc.
    pub opp: Vec<bool>,
    /// Steps taken (lane-change direction parity).
    pub steps: u64,
    /// Player contacts and their fault verdicts (fault.rs), fixed capacity.
    pub faults: FaultLog,
    // Per lane (built once).
    pred: Vec<LaneId>,
    feeder: Vec<LaneId>,
    conn_idx: Vec<u8>,
    last_entry_t: Vec<f32>,
    // Per vehicle.
    pos: Vec<u32>,
    scratch_lane: Vec<LaneId>,
    scratch_s: Vec<f32>,
    side: Vec<i8>,
    leader_id: Vec<VehId>,
    held: Vec<bool>,
    legit: Vec<bool>,
    last_raw: Vec<f32>,
    held_a: Vec<f32>,
    permit: Vec<bool>,
    stopped: Vec<bool>,
    gap_used: Vec<f32>,
    /// Signal decision this phase: 0 none, 1 yellow stop, 2 yellow go, 3 red stop, 4 red run.
    sig_dec: Vec<u8>,
    sig_need: Vec<f32>,
    force_left: Vec<bool>,
    merge_stop: Vec<bool>,
    yield_by: Vec<VehId>,
    yield_yes: Vec<bool>,
    crash_with: Vec<VehId>,
    pass_target: Vec<VehId>,
    slow_t: Vec<f32>,
    /// Seconds in the current pass state.
    pass_t: Vec<f32>,
    player_a: Vec<f32>,
    player_lc: Vec<LaneId>,
    // Fault record per vehicle (fault.rs Party).
    lc_from: Vec<LaneId>,
    lc_rear_gap: Vec<f32>,
    pend_rear_gap: Vec<f32>,
    /// The last lane change was a merge (ramp / lane drop); `pend_merged` is the one about to apply.
    merged: Vec<bool>,
    pend_merged: Vec<bool>,
    ran_red: Vec<bool>,
    failed_yield: Vec<bool>,
    had_priority: Vec<bool>,
    /// The entry granted at the coming line is by priority (green, major road, first at an all-way stop).
    prio: Vec<bool>,
}

fn push_ev(events: &mut Vec<Event>, e: Event) {
    if events.len() < events.capacity() {
        events.push(e);
    }
}

fn virt(gap: f32) -> Neighbor {
    Neighbor { id: NONE, gap, v: 0.0, a: 0.0, class: VehClass::Car, length: 0.0 }
}

fn body(class: VehClass) -> (f32, f32, f32) {
    match class {
        VehClass::Car => (CAR_LENGTH, CAR_MASS, CAR_POWER),
        VehClass::Truck => (TRUCK_LENGTH, TRUCK_MASS, TRUCK_POWER),
    }
}

/// Lanes where MOBIL lane changes happen (not junction, ramp or opposite lanes).
fn lc_lane(k: LaneKind) -> bool {
    matches!(k, LaneKind::Through | LaneKind::Ring | LaneKind::Drop)
}

impl World {
    /// World with the research defaults.
    pub fn new(road: Road, capacity: usize, seed: u64, cfg: Config) -> Self {
        Self::with_params(road, capacity, seed, cfg, Params::default(), &Registry::research()).expect("research models are registered")
    }

    /// World with loaded (possibly modded) parameters and a registry that may hold mod models.
    pub fn with_params(road: Road, capacity: usize, seed: u64, cfg: Config, prm: Params, reg: &Registry) -> Result<Self, String> {
        let models = reg.build(&prm)?;
        let lanes = road.lanes.len();
        let zones = road.zones.len();
        // Unique predecessor of each lane (followers continue backwards onto it).
        let mut pred = vec![NONE; lanes];
        let mut npred = vec![0u32; lanes];
        for (k, ln) in road.lanes.iter().enumerate() {
            if ln.next != NONE {
                npred[ln.next as usize] += 1;
                pred[ln.next as usize] = k as LaneId;
            }
        }
        for (p, &c) in pred.iter_mut().zip(&npred) {
            if c != 1 {
                *p = NONE;
            }
        }
        let mut conn_idx = vec![u8::MAX; lanes];
        for z in &road.zones {
            for k in 0..z.n as usize {
                let c = z.connectors[k];
                if c != NONE {
                    conn_idx[c as usize] = k as u8;
                }
            }
        }
        // Lane feeding each zone connector (first one found).
        let mut feeder = vec![NONE; lanes];
        for (k, ln) in road.lanes.iter().enumerate() {
            for nx in std::iter::once(ln.next).chain(ln.next_alt) {
                if nx != NONE && conn_idx[nx as usize] != u8::MAX && feeder[nx as usize] == NONE {
                    feeder[nx as usize] = k as LaneId;
                }
            }
        }
        let n = capacity;
        Ok(Self {
            cfg,
            prm,
            models,
            index: LaneIndex::new(lanes, capacity),
            road,
            fleet: Fleet::with_capacity(capacity),
            res: Reservations::with_capacity(capacity),
            aws: (0..zones).map(|_| AllWayStop::with_capacity(capacity.min(64))).collect(),
            breaker: DeadlockBreaker::with_capacity(capacity, cfg.deadlock_timeout_s),
            rng: Rng::new(seed),
            t: 0.0,
            events: Vec::with_capacity(EVENT_CAP),
            scratch_a: vec![0.0; n],
            pass_state: vec![PassState::Follow; n],
            opp: vec![false; n],
            steps: 0,
            faults: FaultLog::with_capacity(FAULT_CAP),
            pred,
            feeder,
            conn_idx,
            last_entry_t: vec![f32::NEG_INFINITY; lanes],
            pos: vec![0; n],
            scratch_lane: vec![NONE; n],
            scratch_s: vec![0.0; n],
            side: vec![0; n],
            leader_id: vec![NONE; n],
            held: vec![false; n],
            legit: vec![false; n],
            last_raw: vec![0.0; n],
            held_a: vec![0.0; n],
            permit: vec![false; n],
            stopped: vec![false; n],
            gap_used: vec![f32::INFINITY; n],
            sig_dec: vec![0; n],
            sig_need: vec![0.0; n],
            force_left: vec![false; n],
            merge_stop: vec![false; n],
            yield_by: vec![NONE; n],
            yield_yes: vec![false; n],
            crash_with: vec![NONE; n],
            pass_target: vec![NONE; n],
            slow_t: vec![0.0; n],
            pass_t: vec![0.0; n],
            player_a: vec![0.0; n],
            player_lc: vec![NONE; n],
            lc_from: vec![NONE; n],
            lc_rear_gap: vec![f32::INFINITY; n],
            pend_rear_gap: vec![f32::INFINITY; n],
            merged: vec![false; n],
            pend_merged: vec![false; n],
            ran_red: vec![false; n],
            failed_yield: vec![false; n],
            had_priority: vec![false; n],
            prio: vec![false; n],
        })
    }

    /// Spawn an AI vehicle with a freshly drawn driver; None if the pool is full or the spot is occupied.
    pub fn spawn(&mut self, lane: LaneId, s: f32, v: f32, class: VehClass) -> Option<VehId> {
        if lane as usize >= self.road.lanes.len() {
            return None;
        }
        let d = driver::sample(&self.prm.drivers, &mut self.rng, class);
        self.place(lane, s, v, class, d, false)
    }

    /// Spawn the player's truck (scripted by the scenario through `drive_player`).
    pub fn spawn_player(&mut self, lane: LaneId, s: f32, v: f32) -> Option<VehId> {
        if lane as usize >= self.road.lanes.len() {
            return None;
        }
        // A driver row so AI models can evaluate the player as a follower (MOBIL); never used to drive it.
        let d = driver::sample(&self.prm.drivers, &mut self.rng, VehClass::Truck);
        self.place(lane, s, v, VehClass::Truck, d, true)
    }

    fn place(&mut self, lane: LaneId, s: f32, v: f32, class: VehClass, d: crate::core::DriverParams, player: bool) -> Option<VehId> {
        let (len, mass, power) = body(class);
        let need = d.s0 + v * d.t_headway * 0.5;
        let f = &self.fleet;
        for j in 0..f.high {
            if !f.alive(j) || f.lane[j] != lane || self.opp[j] {
                continue;
            }
            let gap = if f.s[j] >= s { f.s[j] - f.length[j] - s } else { s - len - f.s[j] };
            if gap < need {
                return None;
            }
        }
        let id = self.fleet.spawn(Spawn { lane, s, v, class, length: len, mass, power, driver: d, player })?;
        self.reset_cols(id as usize);
        self.reindex();
        Some(id)
    }

    fn reset_cols(&mut self, i: usize) {
        self.scratch_a[i] = 0.0;
        self.pass_state[i] = PassState::Follow;
        self.opp[i] = false;
        self.scratch_lane[i] = NONE;
        self.side[i] = 0;
        self.leader_id[i] = NONE;
        self.held[i] = false;
        self.legit[i] = false;
        self.last_raw[i] = 0.0;
        self.held_a[i] = 0.0;
        self.permit[i] = false;
        self.stopped[i] = false;
        self.gap_used[i] = f32::INFINITY;
        self.sig_dec[i] = 0;
        self.sig_need[i] = 0.0;
        self.force_left[i] = false;
        self.merge_stop[i] = false;
        self.yield_by[i] = NONE;
        self.yield_yes[i] = false;
        self.crash_with[i] = NONE;
        self.pass_target[i] = NONE;
        self.slow_t[i] = 0.0;
        self.pass_t[i] = 0.0;
        self.player_a[i] = 0.0;
        self.player_lc[i] = NONE;
        self.lc_from[i] = NONE;
        self.lc_rear_gap[i] = f32::INFINITY;
        self.pend_rear_gap[i] = f32::INFINITY;
        self.merged[i] = false;
        self.pend_merged[i] = false;
        self.ran_red[i] = false;
        self.failed_yield[i] = false;
        self.had_priority[i] = false;
        self.prio[i] = false;
    }

    /// Scripted control of the player: target acceleration this step, and an optional turn signal toward
    /// a lane (reserving a gap there) or an immediate lane change.
    pub fn drive_player(&mut self, id: VehId, accel: f32, signal_to: Option<LaneId>, change_now: bool) {
        let i = id as usize;
        if i >= self.fleet.high || !self.fleet.alive(i) || self.fleet.flags[i] & flag::PLAYER == 0 {
            return;
        }
        self.player_a[i] = accel;
        match signal_to {
            Some(c) => {
                let ln = self.road.lane(self.fleet.lane[i]);
                let sig = if c == ln.left {
                    Signal::Left
                } else if c == ln.right {
                    Signal::Right
                } else {
                    Signal::Off
                };
                if self.fleet.signal[i] != sig {
                    self.fleet.signal_t[i] = 0.0;
                }
                self.fleet.signal[i] = sig;
                self.fleet.target_lane[i] = c;
                let (s, len, s0) = (self.fleet.s[i], self.fleet.length[i], self.fleet.driver[i].s0);
                self.res.put(Reservation { by: id, lane: c, s_from: s - len - s0, s_to: s + s0, t_left: RES_T });
                if change_now {
                    self.player_lc[i] = c;
                }
            }
            None => {
                if self.fleet.target_lane[i] != NONE {
                    self.res.clear_by(id);
                    self.fleet.target_lane[i] = NONE;
                    self.fleet.signal[i] = Signal::Off;
                    self.fleet.signal_t[i] = 0.0;
                }
            }
        }
    }

    /// Leader of vehicle `id` (same lane, continuing onto the successor lane), bumper-to-bumper gap.
    pub fn leader(&self, id: VehId) -> Option<Neighbor> {
        let i = id as usize;
        if i >= self.fleet.high || !self.fleet.alive(i) {
            return None;
        }
        let f = &self.fleet;
        self.scan_ahead(f.lane[i], f.s[i], Some(self.pos[i] as usize + 1), f.route_next[i], id, self.opp[i]).0
    }

    /// Follower of vehicle `id` on its lane (continuing back onto predecessor lanes is not needed).
    pub fn follower(&self, id: VehId) -> Option<Neighbor> {
        let i = id as usize;
        if i >= self.fleet.high || !self.fleet.alive(i) {
            return None;
        }
        let f = &self.fleet;
        self.scan_behind(f.lane[i], f.s[i], Some(self.pos[i] as usize), id, self.opp[i]).map(|(j, d)| self.nb(j as usize, d - f.length[i]))
    }

    /// Advance one fixed step `cfg.dt`. No heap allocation.
    pub fn step(&mut self) {
        self.events.clear();
        self.reindex();
        for i in 0..self.fleet.high {
            if !self.fleet.alive(i) {
                continue;
            }
            self.scratch_lane[i] = NONE;
            self.side[i] = 0;
            self.force_left[i] = false;
            self.held[i] = false;
            if self.fleet.flags[i] & flag::PLAYER != 0 {
                self.scratch_a[i] = self.player_a[i];
                let c = self.player_lc[i];
                if c != NONE {
                    self.player_lc[i] = NONE;
                    let from = self.fleet.lane[i];
                    let signalled = self.fleet.signal[i] != Signal::Off;
                    self.scratch_lane[i] = c;
                    self.scratch_s[i] = self.fleet.s[i];
                    self.pend_rear_gap[i] = self.rear_gap_on(i, c);
                    self.res.clear_by(i as VehId);
                    self.fleet.target_lane[i] = NONE;
                    self.fleet.signal[i] = Signal::Off;
                    push_ev(&mut self.events, Event::LaneChange { id: i as VehId, from, to: c, signalled });
                }
                continue;
            }
            if self.fleet.flags[i] & flag::CRASHED != 0 {
                self.scratch_a[i] = 0.0;
                continue;
            }
            self.decide(i);
            if self.held[i] && self.fleet.v[i] < STUCK_SPEED {
                self.fleet.flags[i] |= flag::WAITING;
            } else {
                self.fleet.flags[i] &= !flag::WAITING;
            }
        }
        self.integrate();
        self.reindex();
        self.overlaps();
        self.recovery();
        self.res.tick(self.cfg.dt);
        self.reindex();
        self.t += self.cfg.dt;
        self.steps += 1;
    }

    // ---- index and lookups -------------------------------------------------------------------------

    fn reindex(&mut self) {
        self.index.rebuild(&self.fleet);
        for l in 0..self.road.lanes.len() {
            let (a, b) = (self.index.start[l] as usize, self.index.start[l + 1] as usize);
            for (k, &id) in self.index.order[a..b].iter().enumerate() {
                self.pos[id as usize] = k as u32;
            }
        }
    }

    fn nb(&self, j: usize, gap: f32) -> Neighbor {
        let f = &self.fleet;
        Neighbor { id: j as VehId, gap, v: f.v[j], a: f.a[j], class: f.class[j], length: f.length[j] }
    }

    fn v0(&self, j: usize, lane: LaneId) -> f32 {
        let p = &self.fleet.driver[j];
        (p.v0_factor * self.road.lane(lane).speed_limit).min(p.governed)
    }

    fn ego(&self, j: usize) -> Ego {
        let f = &self.fleet;
        let l = f.lane[j];
        Ego { v: f.v[j], v0: self.v0(j, l), class: f.class[j], mass: f.mass[j], power: f.power[j], grade: self.road.lane(l).grade }
    }

    fn follow(&self, j: usize, ego: &Ego, l1: Option<&Neighbor>, l2: Option<&Neighbor>) -> f32 {
        self.models.follow.accel(&self.prm, ego, &self.fleet.driver[j], l1, l2)
    }

    /// Lane a vehicle takes at the end of its current lane.
    fn intended(&self, j: usize) -> LaneId {
        let r = self.fleet.route_next[j];
        if r != NONE {
            r
        } else {
            self.road.lane(self.fleet.lane[j]).next
        }
    }

    /// Up to two vehicles ahead of the point (lane, s) on the same side, continuing along `first_next`
    /// (then each lane's `next`) up to `LOOK_AHEAD`. `start_k` is the index position to start from on
    /// the first lane (None = first vehicle with s greater than the point). Stops on reaching `skip`.
    fn scan_ahead(&self, lane: LaneId, s: f32, start_k: Option<usize>, first_next: LaneId, skip: VehId, opp: bool) -> (Option<Neighbor>, Option<Neighbor>) {
        let f = &self.fleet;
        let mut out: [Option<Neighbor>; 2] = [None, None];
        let mut n = 0;
        let mut l = lane;
        let mut base = -s;
        let mut k0 = start_k.unwrap_or_else(|| self.index.on_lane(l).partition_point(|&id| f.s[id as usize] <= s));
        'hops: for hop in 0..MAX_HOPS {
            let g = self.index.on_lane(l);
            for &id in &g[k0.min(g.len())..] {
                if id == skip || (n == 1 && out[0].is_some_and(|o| o.id == id)) {
                    break 'hops;
                }
                let j = id as usize;
                if self.opp[j] != opp {
                    continue;
                }
                let front = f.s[j] + base;
                if front > LOOK_AHEAD {
                    break 'hops;
                }
                out[n] = Some(self.nb(j, front - f.length[j]));
                n += 1;
                if n == 2 {
                    break 'hops;
                }
            }
            let ln = self.road.lane(l);
            base += ln.length;
            if base > LOOK_AHEAD {
                break;
            }
            let nx = if hop == 0 && first_next != NONE { first_next } else { ln.next };
            if nx == NONE {
                break;
            }
            l = nx;
            k0 = 0;
        }
        (out[0], out[1])
    }

    /// Nearest vehicle at or behind the point (lane, s) on the same side, continuing back onto the unique
    /// predecessor lane: (id, distance from its front to the point).
    fn scan_behind(&self, lane: LaneId, s: f32, end_k: Option<usize>, skip: VehId, opp: bool) -> Option<(VehId, f32)> {
        let f = &self.fleet;
        let mut l = lane;
        let mut base = s;
        let mut k1 = end_k.unwrap_or_else(|| self.index.on_lane(l).partition_point(|&id| f.s[id as usize] <= s));
        for _ in 0..MAX_HOPS {
            let g = self.index.on_lane(l);
            for &id in g[..k1.min(g.len())].iter().rev() {
                if id == skip {
                    return None;
                }
                let j = id as usize;
                if self.opp[j] != opp {
                    continue;
                }
                let d = base - f.s[j];
                return if d > LOOK_BACK { None } else { Some((id, d)) };
            }
            let p = self.pred[l as usize];
            if p == NONE || base > LOOK_BACK {
                return None;
            }
            l = p;
            base += self.road.lane(p).length;
            k1 = self.index.on_lane(l).len();
        }
        None
    }

    // ---- per-vehicle decisions ---------------------------------------------------------------------

    fn decide(&mut self, i: usize) {
        let lane = self.fleet.lane[i];
        let ln = *self.road.lane(lane);
        let ego = self.ego(i);
        let opp = self.opp[i];
        let (s, route) = (self.fleet.s[i], self.fleet.route_next[i]);
        let (l1, l2) = self.scan_ahead(lane, s, Some(self.pos[i] as usize + 1), route, i as VehId, opp);
        self.leader_id[i] = l1.map_or(NONE, |n| n.id);
        let a_follow = self.follow(i, &ego, l1.as_ref(), l2.as_ref());
        let mut a = a_follow;
        if !opp && let Some(g) = self.stop_line(i) {
            a = a.min(self.follow(i, &ego, Some(&virt(g)), None));
        }
        a = self.react(i, a, l1.as_ref());
        if !opp {
            a = self.merge_step(i, a);
        }
        if ln.oncoming != NONE {
            a = self.overtake_step(i, &ego, l1.as_ref(), a);
        }
        if !self.opp[i] && self.side[i] == 0 {
            a = self.honour(i, a);
            if self.scratch_lane[i] == NONE {
                self.lane_change(i, &ego, l1.as_ref(), a_follow);
            }
        }
        if self.prm.avoid.enabled
            && let Some(n) = l1.filter(|n| n.id != NONE && self.fleet.flags[n.id as usize] & flag::PLAYER != 0)
        {
            let p = self.fleet.driver[i];
            let v = self.fleet.v[i];
            if let Avoid::Brake(d) = avoid::rear_threat(&self.prm.avoid, &p, self.fleet.class[i], v, n.gap, v - n.v) {
                a = a.min(-d.abs());
            }
        }
        self.scratch_a[i] = a.max(-self.fleet.class[i].emergency_decel());
    }

    /// Step 3: hold the previous acceleration for a reaction time when a new braking demand appears.
    fn react(&mut self, i: usize, a_new: f32, l1: Option<&Neighbor>) -> f32 {
        let dt = self.cfg.dt;
        let prev = self.last_raw[i];
        self.last_raw[i] = a_new;
        if self.fleet.react_left[i] > 0.0 {
            self.fleet.react_left[i] -= dt;
            return if self.fleet.react_left[i] > 0.0 { self.held_a[i] } else { a_new };
        }
        if a_new < 0.0 && a_new < prev - REACT_JUMP {
            let lead_decel = l1.map_or(0.0, |n| -n.a);
            let kind = if lead_decel > UNEXPECTED_DECEL { EventKind::Unexpected } else { EventKind::Expected };
            let p = self.fleet.driver[i];
            let rt = driver::reaction_time(&self.prm.drivers, &mut self.rng, &p, kind);
            self.fleet.react_left[i] = rt - dt;
            if self.fleet.react_left[i] > 0.0 {
                self.held_a[i] = self.fleet.a[i];
                return self.held_a[i];
            }
        }
        a_new
    }

    fn hold(&mut self, i: usize, gap: f32) -> Option<f32> {
        self.held[i] = true;
        Some(gap)
    }

    /// Step 2: stop lines. Returns the distance to a line acting as a stopped virtual leader.
    fn stop_line(&mut self, i: usize) -> Option<f32> {
        let lane = self.fleet.lane[i];
        let ln = *self.road.lane(lane);
        let (s, v) = (self.fleet.s[i], self.fleet.v[i]);
        let dist = ln.length - s;
        let nx = self.intended(i);
        if nx == NONE {
            // A merge lane with nowhere to go: its end is a wall (the merge model decides when to leave).
            return if ln.merge_into != NONE && dist <= LOOK_AHEAD { Some(dist) } else { None };
        }
        if dist > LOOK_AHEAD {
            return None;
        }
        if ln.kind != LaneKind::Approach {
            // Look one lane further: a short controlled approach that must be stopped for.
            let nl = self.road.lane(nx);
            let must = nl.kind == LaneKind::Approach
                && match nl.stop {
                    StopControl::Stop | StopControl::Yield => true,
                    StopControl::Signal(k) => self.road.signals[k as usize].aspect(self.t) != Aspect::Green,
                    StopControl::None => false,
                };
            return if must && dist + nl.length <= LOOK_AHEAD { Some(dist + nl.length) } else { None };
        }
        if self.permit[i] {
            return None;
        }
        let z = ln.zone;
        let mv = self.road.lane(nx).movement;
        let zc = if z != NONE { self.road.zones[z as usize].control } else { ZoneControl::Priority };
        let p = self.fleet.driver[i];
        if let StopControl::Signal(k) = ln.stop {
            let sp = self.road.signals[k as usize];
            match sp.aspect(self.t) {
                Aspect::Green => {
                    self.sig_dec[i] = 0;
                    if matches!(mv, Movement::MajorLeft | Movement::MinorLeft) && z != NONE {
                        return self.gap_entry(i, Entry::Rolling, dist, nx, mv);
                    }
                    if let Some(b) = self.box_blocker(i, nx) {
                        self.breaker.set_wait(i as VehId, b);
                        return self.hold(i, dist);
                    }
                    self.prio[i] = true;
                    return None;
                }
                Aspect::Yellow => {
                    if self.sig_dec[i] == 0 {
                        let ttl = dist / v.max(0.1);
                        let c = conflict::yellow_decision(&self.prm.conflict, &mut self.rng, &p, ttl, v, self.fleet.class[i].emergency_decel());
                        self.sig_dec[i] = if c == YellowChoice::Go { 2 } else { 1 };
                    }
                }
                Aspect::Red => {
                    if self.sig_dec[i] != 2 && self.sig_dec[i] < 3 && dist / v.max(0.1) <= RED_DECIDE_T {
                        let into = (self.t - sp.offset).rem_euclid(sp.cycle) - sp.green - sp.yellow;
                        let run = p.red_runner && conflict::runs_red(&self.prm.conflict, &mut self.rng, &p, into);
                        self.sig_dec[i] = if run { 4 } else { 3 };
                    }
                }
            }
            if matches!(self.sig_dec[i], 2 | 4) {
                self.permit[i] = true;
                self.gap_used[i] = f32::INFINITY;
                return None;
            }
            return self.hold(i, dist);
        }
        let mode = if zc == ZoneControl::AllWayStop {
            Entry::AllWay
        } else if ln.stop == StopControl::Stop {
            Entry::Stop
        } else if ln.stop == StopControl::Yield || mv == Movement::RoundaboutEntry || (z != NONE && !mv.is_major()) {
            Entry::Yield
        } else if mv == Movement::MajorLeft && z != NONE {
            Entry::Rolling
        } else {
            Entry::Go
        };
        if mode == Entry::Go {
            if z != NONE && let Some(b) = self.box_blocker(i, nx) {
                self.breaker.set_wait(i as VehId, b);
                return self.hold(i, dist);
            }
            self.prio[i] = true;
            return None;
        }
        self.gap_entry(i, mode, dist, nx, mv)
    }

    /// Gap acceptance (HCM) or all-way-stop order at the line; grants the sticky permit.
    fn gap_entry(&mut self, i: usize, mode: Entry, dist: f32, cn: LaneId, mv: Movement) -> Option<f32> {
        let lane = self.fleet.lane[i];
        let ln = *self.road.lane(lane);
        let v = self.fleet.v[i];
        let near = dist <= STOP_ZONE;
        let arrived = match mode {
            Entry::Stop | Entry::AllWay => near && v < STOP_V,
            Entry::Yield => near && v < YIELD_V,
            Entry::Rolling => dist <= ROLL_ZONE,
            Entry::Go => true,
        };
        if arrived && !self.stopped[i] {
            self.stopped[i] = true;
            if mode == Entry::AllWay {
                self.aws[ln.zone as usize].arrive(i as VehId);
            }
        }
        if !self.stopped[i] {
            return self.hold(i, dist);
        }
        let z = ln.zone;
        let ci = self.conn_idx[cn as usize];
        if z == NONE || ci == u8::MAX {
            self.permit[i] = true;
            self.gap_used[i] = f32::INFINITY;
            return None;
        }
        if let Some(b) = self.box_blocker(i, cn) {
            self.breaker.set_wait(i as VehId, b);
            return self.hold(i, dist);
        }
        let (gap_t, blocker) = self.conflict_time(i, z, ci, mode != Entry::AllWay);
        let ok = if mode == Entry::AllWay {
            let zone = &self.road.zones[z as usize];
            let mine = zone.conflicts[ci as usize];
            let (road, fleet, conn_idx) = (&self.road, &self.fleet, &self.conn_idx);
            let first = self.aws[z as usize].may_go(i as VehId, |j| {
                let j = j as usize;
                let lj = fleet.lane[j];
                if lj == NONE || !fleet.alive(j) {
                    return false;
                }
                let lnj = road.lane(lj);
                let cj = if lnj.kind == LaneKind::Approach {
                    if fleet.route_next[j] != NONE { fleet.route_next[j] } else { lnj.next }
                } else {
                    lj
                };
                if cj == NONE {
                    return false;
                }
                let k = conn_idx[cj as usize];
                k != u8::MAX && (mine >> k) & 1 == 1
            });
            first && gap_t > 0.0
        } else {
            let p = self.fleet.driver[i];
            let heavy = self.fleet.class[i] == VehClass::Truck;
            let crit = self.models.gap.critical_gap(&self.prm, mv, heavy, ln.grade * 100.0, &p, self.fleet.wait_t[i]);
            let tf = self.models.gap.follow_up(&self.prm, mv, heavy, &p);
            // HCM: n vehicles share a gap g when g >= tc + (n-1) tf; a queued follower that keeps the
            // follow-up headway behind the vehicle that just entered needs tc - tf of what is left.
            let since = self.t - self.last_entry_t[lane as usize];
            let thr = if since < tf {
                f32::INFINITY
            } else if since < 1.5 * tf {
                crit - tf
            } else {
                crit
            };
            conflict::accept(gap_t, thr)
        };
        if ok {
            self.permit[i] = true;
            self.prio[i] = mode == Entry::AllWay;
            self.gap_used[i] = gap_t;
            self.breaker.clear_wait(i as VehId);
            None
        } else {
            if blocker != NONE {
                self.breaker.set_wait(i as VehId, blocker);
            }
            self.hold(i, dist)
        }
    }

    /// Time (s) until the nearest conflicting vehicle reaches the crossing with connector `ci` of zone
    /// `z` (0 when one occupies it), and who it is. `feeders` adds vehicles still on the lanes feeding
    /// the conflicting connectors that have the right to enter.
    fn conflict_time(&self, i: usize, z: u32, ci: u8, feeders: bool) -> (f32, VehId) {
        let f = &self.fleet;
        let zone = &self.road.zones[z as usize];
        let mut best = f32::INFINITY;
        let mut who = NONE;
        for k in 0..zone.n as usize {
            if (zone.conflicts[ci as usize] >> k) & 1 == 0 {
                continue;
            }
            let cj = zone.connectors[k];
            if cj == NONE {
                continue;
            }
            let x = zone.cross_s[k][ci as usize];
            for &id in self.index.on_lane(cj) {
                let j = id as usize;
                if j == i || f.s[j] - f.length[j] >= x {
                    continue;
                }
                let t = if f.s[j] >= x { 0.0 } else { (x - f.s[j]) / f.v[j].max(GAP_V_MIN) };
                if t < best {
                    best = t;
                    who = id;
                }
            }
            let fl = self.feeder[cj as usize];
            if !feeders || fl == NONE {
                continue;
            }
            let fln = self.road.lane(fl);
            for &id in self.index.on_lane(fl).iter().rev() {
                let j = id as usize;
                if j == i || self.opp[j] || self.intended(j) != cj {
                    continue;
                }
                let has_right = match fln.stop {
                    StopControl::None => true,
                    StopControl::Signal(sg) => self.permit[j] || self.road.signals[sg as usize].aspect(self.t) == Aspect::Green,
                    _ => self.permit[j],
                };
                let d = fln.length - f.s[j] + x;
                if has_right && d <= LOOK_AHEAD {
                    let t = d / f.v[j].max(GAP_V_MIN);
                    if t < best {
                        best = t;
                        who = id;
                    }
                }
                break;
            }
        }
        (best, who)
    }

    /// Do not block the box: the vehicle that stops `i` from clearing the junction, if any.
    fn box_blocker(&self, i: usize, cn: LaneId) -> Option<VehId> {
        let f = &self.fleet;
        let need = f.length[i] + f.driver[i].s0;
        let cl = self.road.lane(cn);
        let first = |l: LaneId| self.index.on_lane(l).iter().copied().find(|&id| !self.opp[id as usize]);
        let (space, j) = if let Some(j) = first(cn) {
            (f.s[j as usize] - f.length[j as usize], j)
        } else {
            if cl.next == NONE {
                return None;
            }
            let j = first(cl.next)?;
            (cl.length + f.s[j as usize] - f.length[j as usize], j)
        };
        (space < need && f.v[j as usize] < QUEUE_V).then_some(j)
    }

    /// Step 4: merging lanes (ramp / drop) and through-lane courtesy toward mergers.
    fn merge_step(&mut self, i: usize, mut a: f32) -> f32 {
        let lane = self.fleet.lane[i];
        let ln = *self.road.lane(lane);
        let (s, v, len) = (self.fleet.s[i], self.fleet.v[i], self.fleet.length[i]);
        let p = self.fleet.driver[i];
        let m = ln.merge_into;
        if matches!(ln.kind, LaneKind::OnRamp | LaneKind::Drop) && m != NONE {
            let sp = s + ln.merge_offset;
            let leftward = ln.left == m;
            if sp < 0.0 || !(leftward || ln.right == m) {
                return a;
            }
            let dist_to_end = ln.length - s;
            let lead = self.scan_ahead(m, sp, None, NONE, i as VehId, false).0;
            let lag = self.scan_behind(m, sp, None, i as VehId, false).map(|(j, d)| self.nb(j as usize, d - len));
            let view = MergeView { v, len, dist_to_end, lead, lag, zipper: ln.kind == LaneKind::Drop };
            match merge::ramp_decision(&self.prm.merge, &view, &p) {
                MergeAction::Go => {
                    let clear = lead.is_none_or(|n| n.gap > 0.0) && lag.is_none_or(|n| n.gap > 0.0);
                    if clear && self.parity_ok(leftward) && !self.player_blocks(i, m, sp) {
                        self.pend_rear_gap[i] = lag.map_or(f32::INFINITY, |n| n.gap);
                        self.pend_merged[i] = true;
                        self.scratch_lane[i] = m;
                        self.scratch_s[i] = sp;
                        push_ev(&mut self.events, Event::Merge { id: i as VehId, dist_to_end });
                    }
                }
                MergeAction::Adjust(x) => a = a.min(x),
                MergeAction::StopAtEnd(d) => {
                    a = a.min(-d.abs());
                    if !self.merge_stop[i] {
                        self.merge_stop[i] = true;
                        push_ev(&mut self.events, Event::MergeStop { id: i as VehId });
                    }
                }
            }
            return a;
        }
        // Through lane: a merger on a neighbouring lane that ends into this one.
        for r in [ln.right, ln.left] {
            if r == NONE {
                continue;
            }
            let rl = *self.road.lane(r);
            if rl.merge_into != lane || !matches!(rl.kind, LaneKind::OnRamp | LaneKind::Drop) {
                continue;
            }
            let from = s - len - rl.merge_offset;
            let g = self.index.on_lane(r);
            let k = g.partition_point(|&id| self.fleet.s[id as usize] <= from);
            let Some(&mid) = g[k..].iter().find(|&&id| !self.opp[id as usize]) else { continue };
            let j = mid as usize;
            let proj = self.fleet.s[j] + rl.merge_offset;
            if proj < 0.0 {
                continue;
            }
            let gap = proj - self.fleet.length[j] - s;
            if gap > COURTESY_RANGE {
                continue;
            }
            let merger = self.nb(j, gap);
            let left_free = ln.left != NONE && lc_lane(self.road.lane(ln.left).kind) && {
                let fr = self.scan_ahead(ln.left, s, None, NONE, i as VehId, false).0.is_none_or(|n| n.gap > p.s0 + v * p.t_headway);
                let rr = self.scan_behind(ln.left, s, None, i as VehId, false).is_none_or(|(_, d)| d - len > p.s0 + v * p.t_headway);
                fr && rr
            };
            match merge::through_courtesy(&self.prm.merge, v, &p, &merger, rl.length - self.fleet.s[j], left_free) {
                Courtesy::None => {}
                Courtesy::MoveLeft => self.force_left[i] = true,
                Courtesy::EaseOff(d) => a = a.min(-d.abs()),
            }
        }
        a
    }

    /// Lane changes alternate direction by step (left on even steps) so two vehicles never move into the
    /// same gap from both sides in one step.
    fn parity_ok(&self, leftward: bool) -> bool {
        self.steps.is_multiple_of(2) == leftward
    }

    /// Step 5: honour other drivers' signalled reservations ahead on this lane.
    fn honour(&mut self, i: usize, a: f32) -> f32 {
        if !self.cfg.honour_signals {
            return a;
        }
        let (lane, s, v) = (self.fleet.lane[i], self.fleet.s[i], self.fleet.v[i]);
        let mut best = f32::INFINITY;
        let mut by = NONE;
        for r in self.res.active() {
            if r.lane != lane || r.by as usize == i {
                continue;
            }
            let d = r.s_from - s;
            if d >= 0.0 && d < best {
                best = d;
                by = r.by;
            }
        }
        if by == NONE {
            return a;
        }
        let p = self.fleet.driver[i];
        if self.yield_by[i] != by {
            self.yield_by[i] = by;
            self.yield_yes[i] = mobil::yields(&self.prm.mobil, &mut self.rng, &p, best / v.max(1.0));
        }
        if self.yield_yes[i] {
            let v_req = self.fleet.v[by as usize];
            a.min(-mobil::yield_decel(&self.prm.mobil, &p, best, v, v_req))
        } else {
            a
        }
    }

    /// MOBIL evaluation of moving vehicle `i` to the adjacent lane `c`.
    fn lc_eval(&self, i: usize, ego: &Ego, l1: Option<&Neighbor>, a_now: f32, c: LaneId, mandatory: bool) -> LcDecision {
        let f = &self.fleet;
        let lane = f.lane[i];
        let (s, len) = (f.s[i], f.length[i]);
        let me = i as VehId;
        let (nl1, nl2) = self.scan_ahead(c, s, None, NONE, me, false);
        let nf = self.scan_behind(c, s, None, me, false);
        let gap_front = nl1.map_or(f32::INFINITY, |n| n.gap);
        let gap_rear = nf.map_or(f32::INFINITY, |(_, d)| d - len);
        if gap_front <= 0.0 || gap_rear <= 0.0 {
            return LcDecision::Stay;
        }
        let ego_c = Ego { v0: self.v0(i, c), ..*ego };
        let a_self_new = self.follow(i, &ego_c, nl1.as_ref(), nl2.as_ref());
        let (mut a_newf_now, mut a_newf_new, mut nf_class, mut v_newf) = (0.0, 0.0, VehClass::Car, 0.0);
        if let Some((fid, d)) = nf {
            let j = fid as usize;
            let e = Ego { v0: self.v0(j, c), ..self.ego(j) };
            let lead_now = nl1.map(|n| Neighbor { gap: n.gap + d, ..n });
            a_newf_now = self.follow(j, &e, lead_now.as_ref(), None);
            a_newf_new = self.follow(j, &e, Some(&self.nb(i, d - len)), lead_now.as_ref());
            nf_class = f.class[j];
            v_newf = f.v[j];
        }
        let of = self.scan_behind(lane, s, Some(self.pos[i] as usize), me, false);
        let (mut a_oldf_now, mut a_oldf_new) = (0.0, 0.0);
        if let Some((oid, d)) = of {
            let j = oid as usize;
            let e = self.ego(j);
            let after = l1.map(|n| Neighbor { gap: n.gap + d, ..*n });
            a_oldf_now = self.follow(j, &e, Some(&self.nb(i, d - len)), after.as_ref());
            a_oldf_new = self.follow(j, &e, after.as_ref(), None);
        }
        let inp = LcInput {
            a_self_now: a_now,
            a_self_new,
            a_newf_now,
            a_newf_new,
            has_new_follower: nf.is_some(),
            a_oldf_now,
            a_oldf_new,
            has_old_follower: of.is_some(),
            gap_front,
            gap_rear,
            new_follower_class: nf_class,
            new_leader_class: nl1.map_or(VehClass::Car, |n| n.class),
            self_class: f.class[i],
            self_len: len,
            v_newf,
            toward_keep_side: if c == self.road.lane(lane).right { 1 } else { -1 },
            since_lc: f.since_lc[i],
            mandatory,
        };
        self.models.lane_change.decide(&self.prm, &inp, &f.driver[i], self.cfg.keep_side_bias)
    }

    fn do_change(&mut self, i: usize, to: LaneId, signalled: bool) {
        if self.player_blocks(i, to, self.fleet.s[i]) {
            self.cancel_signal(i);
            return;
        }
        self.pend_rear_gap[i] = self.rear_gap_on(i, to);
        let from = self.fleet.lane[i];
        self.scratch_lane[i] = to;
        self.scratch_s[i] = self.fleet.s[i];
        self.res.clear_by(i as VehId);
        self.fleet.target_lane[i] = NONE;
        self.fleet.signal[i] = Signal::Off;
        self.fleet.signal_t[i] = 0.0;
        push_ev(&mut self.events, Event::LaneChange { id: i as VehId, from, to, signalled });
    }

    /// Bumper gap behind vehicle `i` if it stood on lane `c` at its current s.
    fn rear_gap_on(&self, i: usize, c: LaneId) -> f32 {
        let s = self.fleet.s[i];
        self.scan_behind(c, s, None, i as VehId, false).map_or(f32::INFINITY, |(_, d)| d - self.fleet.length[i])
    }

    /// Avoidance: a lane change or merge of `i` onto lane `c` at `s` whose footprint (with the driver's
    /// jam distance as margin) overlaps the player's is aborted when `avoid::lane_change_threat` says so.
    fn player_blocks(&self, i: usize, c: LaneId, s: f32) -> bool {
        if !self.prm.avoid.enabled {
            return false;
        }
        let f = &self.fleet;
        let m = f.driver[i].s0;
        let (lo, hi) = (s - f.length[i] - m, s + m);
        self.index.on_lane(c).iter().any(|&id| {
            let j = id as usize;
            if f.flags[j] & flag::PLAYER == 0 || self.opp[j] {
                return false;
            }
            let overlap = hi.min(f.s[j]) - lo.max(f.s[j] - f.length[j]);
            overlap > 0.0 && avoid::lane_change_threat(&self.prm.avoid, overlap, 0.0) == Avoid::Abort
        })
    }

    fn cancel_signal(&mut self, i: usize) {
        self.res.clear_by(i as VehId);
        self.fleet.target_lane[i] = NONE;
        self.fleet.signal[i] = Signal::Off;
        self.fleet.signal_t[i] = 0.0;
    }

    /// Step 5: MOBIL lane changes with turn signals and gap reservations.
    fn lane_change(&mut self, i: usize, ego: &Ego, l1: Option<&Neighbor>, a_now: f32) {
        let lane = self.fleet.lane[i];
        let ln = *self.road.lane(lane);
        if !lc_lane(ln.kind) {
            return;
        }
        let tl = self.fleet.target_lane[i];
        if tl != NONE {
            if tl != ln.left && tl != ln.right {
                self.cancel_signal(i);
                return;
            }
            let (s, len, s0) = (self.fleet.s[i], self.fleet.length[i], self.fleet.driver[i].s0);
            self.res.put(Reservation { by: i as VehId, lane: tl, s_from: s - len - s0, s_to: s + s0, t_left: RES_T });
            if self.fleet.signal_t[i] >= self.sig_need[i] && self.parity_ok(tl == ln.left) {
                let mandatory = tl == ln.left && self.force_left[i];
                if matches!(self.lc_eval(i, ego, l1, a_now, tl, mandatory), LcDecision::Change(_)) {
                    self.do_change(i, tl, true);
                    return;
                }
            }
            if self.fleet.signal_t[i] > SIGNAL_GIVE_UP {
                self.cancel_signal(i);
            }
            return;
        }
        // One direction per step (see parity_ok).
        let c = if self.parity_ok(true) { ln.left } else { ln.right };
        if c == NONE || !lc_lane(self.road.lane(c).kind) {
            return;
        }
        let mandatory = c == ln.left && self.force_left[i];
        if !matches!(self.lc_eval(i, ego, l1, a_now, c, mandatory), LcDecision::Change(_)) {
            return;
        }
        let p = self.fleet.driver[i];
        match driver::signal_timing(&self.prm.drivers, &mut self.rng, &p, mandatory) {
            SignalTiming::Before => {
                self.fleet.target_lane[i] = c;
                self.fleet.signal[i] = if c == ln.left { Signal::Left } else { Signal::Right };
                self.fleet.signal_t[i] = 0.0;
                self.sig_need[i] = self.rng.range(SIGNAL_MIN, SIGNAL_MAX);
                let (s, len) = (self.fleet.s[i], self.fleet.length[i]);
                self.res.put(Reservation { by: i as VehId, lane: c, s_from: s - len - p.s0, s_to: s + p.s0, t_left: RES_T });
            }
            SignalTiming::During => self.do_change(i, c, true),
            SignalTiming::Never => self.do_change(i, c, false),
        }
    }

    /// Step 6: two-lane overtaking state machine.
    fn overtake_step(&mut self, i: usize, ego: &Ego, l1: Option<&Neighbor>, mut a: f32) -> f32 {
        let dt = self.cfg.dt;
        let lane = self.fleet.lane[i];
        let ln = *self.road.lane(lane);
        let (s, v, len) = (self.fleet.s[i], self.fleet.v[i], self.fleet.length[i]);
        let p = self.fleet.driver[i];
        let opp = self.opp[i];
        let (lead_gap, lead_v, lead_len) = if opp {
            let t = self.pass_target[i] as usize;
            if self.pass_target[i] != NONE && self.fleet.alive(t) && self.fleet.lane[t] == lane {
                (self.fleet.s[t] - self.fleet.length[t] - s, self.fleet.v[t], self.fleet.length[t])
            } else {
                (f32::NEG_INFINITY, 0.0, 0.0)
            }
        } else {
            match l1 {
                Some(n) => {
                    if n.gap < SLOW_GAP && v < ego.v0 - SLOW_DV {
                        self.slow_t[i] += dt;
                    } else {
                        self.slow_t[i] = 0.0;
                    }
                    (n.gap, n.v, n.length)
                }
                None => {
                    self.slow_t[i] = 0.0;
                    (f32::INFINITY, ego.v0, 0.0)
                }
            }
        };
        // Nearest oncoming vehicle ahead (its s on the oncoming lane is below ours mapped).
        let o = ln.oncoming;
        let so = ln.oncoming_offset - s;
        let og = self.index.on_lane(o);
        let k = og.partition_point(|&id| self.fleet.s[id as usize] <= so);
        let (od, ov) = og[..k]
            .iter()
            .rev()
            .find(|&&id| !self.opp[id as usize])
            .map_or((f32::INFINITY, 0.0), |&id| (so - self.fleet.s[id as usize], self.fleet.v[id as usize]));
        // Sight: the synthetic roads are straight, so sight runs to the end of the two-lane road.
        let (mut sight, mut zone_left) = (ln.length - s, if ln.passing_allowed { ln.length - s } else { 0.0 });
        let mut zone_open = ln.passing_allowed;
        let mut l = ln.next;
        for _ in 0..MAX_HOPS {
            if l == NONE || l == lane {
                break;
            }
            let nl = self.road.lane(l);
            if nl.oncoming == NONE {
                break;
            }
            sight += nl.length;
            zone_open = zone_open && nl.passing_allowed;
            if zone_open {
                zone_left += nl.length;
            }
            l = nl.next;
        }
        let view = PassView {
            v,
            v_desired: ego.v0,
            len,
            lead_gap,
            lead_v,
            lead_len,
            oncoming_dist: od,
            oncoming_v: ov,
            sight,
            zone_left,
            max_accel: idm::power_cap(&self.prm.idm, ego, p.a_max),
            follow_slow_t: self.slow_t[i],
            state_t: self.pass_t[i],
            back_in_lane: !opp,
        };
        let state = self.pass_state[i];
        let mut new = overtake::step(&self.prm.overtake, state, &view, &p);
        let id = i as VehId;
        if !opp {
            if new == PassState::Passing {
                match l1 {
                    Some(n) if n.id != NONE => {
                        self.side[i] = 1;
                        self.pass_target[i] = n.id;
                        push_ev(&mut self.events, Event::PassStart { id });
                    }
                    _ => new = PassState::Follow,
                }
            } else if matches!(new, PassState::Abort | PassState::Return) {
                new = PassState::Follow;
            }
        } else {
            match new {
                PassState::Abort => {
                    if state != PassState::Abort {
                        push_ev(&mut self.events, Event::PassAbort { id });
                    }
                    a = a.min(-p.b_comf);
                    if lead_gap > p.s0 {
                        self.side[i] = -1;
                        new = PassState::Follow;
                    }
                }
                PassState::Passing | PassState::Wait => new = PassState::Passing,
                PassState::Return | PassState::Follow => {
                    if lead_gap < -(len + lead_len + p.s0) {
                        self.side[i] = -1;
                        push_ev(&mut self.events, Event::PassDone { id });
                        new = PassState::Follow;
                    } else {
                        new = PassState::Passing;
                    }
                }
            }
        }
        if new != state {
            self.pass_t[i] = 0.0;
        } else {
            self.pass_t[i] += dt;
        }
        self.pass_state[i] = new;
        a
    }

    // ---- integration, lane ends, overlaps, recovery ------------------------------------------------

    fn integrate(&mut self) {
        let dt = self.cfg.dt;
        for i in 0..self.fleet.high {
            if !self.fleet.alive(i) {
                continue;
            }
            let player = self.fleet.flags[i] & flag::PLAYER != 0;
            let crashed = self.fleet.flags[i] & flag::CRASHED != 0 && !player;
            let a = if crashed { 0.0 } else { self.scratch_a[i] };
            let v = self.fleet.v[i];
            let (ds, vn) = if crashed {
                (0.0, 0.0)
            } else if v + a * dt < 0.0 {
                (if a < 0.0 { -v * v / (2.0 * a) } else { 0.0 }, 0.0)
            } else {
                (v * dt + 0.5 * a * dt * dt, v + a * dt)
            };
            self.fleet.s[i] += ds;
            self.fleet.v[i] = vn;
            self.fleet.a[i] = a;
            self.fleet.since_lc[i] += dt;
            if self.fleet.signal[i] != Signal::Off {
                self.fleet.signal_t[i] += dt;
            }
            let to = self.scratch_lane[i];
            if to != NONE {
                self.scratch_lane[i] = NONE;
                self.lc_from[i] = self.fleet.lane[i];
                self.lc_rear_gap[i] = self.pend_rear_gap[i];
                self.merged[i] = self.pend_merged[i];
                self.pend_merged[i] = false;
                self.fleet.lane[i] = to;
                self.fleet.s[i] = self.scratch_s[i] + ds;
                self.fleet.since_lc[i] = 0.0;
                self.permit[i] = false;
                self.stopped[i] = false;
                self.sig_dec[i] = 0;
            }
            match self.side[i] {
                1 => self.opp[i] = true,
                -1 => {
                    self.opp[i] = false;
                    self.pass_target[i] = NONE;
                }
                _ => {}
            }
            self.side[i] = 0;
            for _ in 0..MAX_HOPS {
                let l = self.fleet.lane[i];
                let len = self.road.lane(l).length;
                if self.fleet.s[i] <= len {
                    break;
                }
                let over = self.fleet.s[i] - len;
                let nx = self.intended(i);
                self.fleet.route_next[i] = NONE;
                if nx == NONE {
                    // Leaves the network (not a Removed event).
                    self.kill(i);
                    break;
                }
                self.enter_lane(i, l, nx);
                self.fleet.s[i] = over;
            }
        }
    }

    fn enter_lane(&mut self, i: usize, from: LaneId, to: LaneId) {
        let fl = *self.road.lane(from);
        let tl = *self.road.lane(to);
        let id = i as VehId;
        if fl.zone != NONE && fl.kind != LaneKind::Approach && (tl.zone != fl.zone || tl.kind == LaneKind::Approach) {
            self.aws[fl.zone as usize].leave(id);
        }
        if tl.zone != NONE && tl.kind != LaneKind::Approach && (fl.kind == LaneKind::Approach || fl.zone != tl.zone) {
            let gap_s = if self.permit[i] { self.gap_used[i] } else { f32::INFINITY };
            push_ev(&mut self.events, Event::ZoneEnter { id, zone: tl.zone, gap_s });
            if let StopControl::Signal(k) = fl.stop
                && self.road.signals[k as usize].aspect(self.t) == Aspect::Red
            {
                push_ev(&mut self.events, Event::RedRun { id });
            }
            self.last_entry_t[from as usize] = self.t;
            let aspect = match fl.stop {
                StopControl::Signal(k) => Some(self.road.signals[k as usize].aspect(self.t)),
                _ => None,
            };
            self.ran_red[i] = aspect == Some(Aspect::Red);
            if self.fleet.flags[i] & flag::PLAYER != 0 {
                // The player's gap choice is not known: priority from the control only, never "failed".
                self.had_priority[i] = aspect == Some(Aspect::Green) || (fl.stop == StopControl::None && tl.movement.is_major());
                self.failed_yield[i] = false;
            } else {
                self.had_priority[i] = self.prio[i];
                self.failed_yield[i] = !self.prio[i] && !self.permit[i];
            }
        } else if tl.zone == NONE || tl.kind == LaneKind::Approach {
            self.ran_red[i] = false;
            self.had_priority[i] = false;
            self.failed_yield[i] = false;
        }
        self.prio[i] = false;
        self.fleet.lane[i] = to;
        self.permit[i] = false;
        self.stopped[i] = false;
        self.gap_used[i] = f32::INFINITY;
        self.sig_dec[i] = 0;
        self.merge_stop[i] = false;
        self.fleet.wait_t[i] = 0.0;
        self.fleet.flags[i] &= !flag::WAITING;
        self.breaker.clear_wait(id);
        if self.opp[i] && tl.oncoming == NONE {
            self.opp[i] = false;
            self.pass_target[i] = NONE;
            self.pass_state[i] = PassState::Follow;
        }
    }

    /// Take a vehicle out of the world and out of every table that refers to it.
    fn kill(&mut self, i: usize) {
        let id = i as VehId;
        let l = self.fleet.lane[i];
        if l != NONE {
            let z = self.road.lane(l).zone;
            if z != NONE {
                self.aws[z as usize].leave(id);
            }
        }
        self.res.clear_by(id);
        self.breaker.clear_wait(id);
        for w in self.breaker.waits_for.iter_mut() {
            if *w == id {
                *w = NONE;
            }
        }
        self.fleet.despawn(id);
        self.opp[i] = false;
        self.pass_state[i] = PassState::Follow;
    }

    fn party(&self, i: usize) -> Party {
        let f = &self.fleet;
        Party {
            id: i as VehId,
            player: f.flags[i] & flag::PLAYER != 0,
            class: f.class[i],
            lane: f.lane[i],
            s: f.s[i],
            v: f.v[i],
            a: f.a[i],
            length: f.length[i],
            signal: f.signal[i],
            since_lc: f.since_lc[i],
            lc_from: self.lc_from[i],
            lc_rear_gap: self.lc_rear_gap[i],
            ran_red: self.ran_red[i],
            failed_yield: self.failed_yield[i],
            had_priority: self.had_priority[i],
            merged: self.merged[i],
        }
    }

    fn crash(&mut self, a: usize, b: usize) {
        if self.crash_with[a] != b as VehId && self.crash_with[b] != a as VehId {
            push_ev(&mut self.events, Event::Crash { a: a as VehId, b: b as VehId });
            let pl = flag::PLAYER;
            if (self.fleet.flags[a] | self.fleet.flags[b]) & pl != 0 {
                let (pa, pb) = (self.party(a), self.party(b));
                let la = *self.road.lane(pa.lane);
                let zone = if la.kind != LaneKind::Approach { la.zone } else { NONE };
                let head_on = self.opp[a] != self.opp[b];
                let closing_v = if head_on { pa.v + pb.v } else { (pa.v - pb.v).abs() };
                let c = Contact { t: self.t, a: pa, b: pb, zone, closing_v };
                let v = fault::decide(&self.prm.fault, &c);
                self.faults.push(c, v);
            }
            self.crash_with[a] = b as VehId;
            self.crash_with[b] = a as VehId;
        }
        for k in [a, b] {
            self.fleet.flags[k] |= flag::CRASHED;
            if self.fleet.flags[k] & flag::PLAYER == 0 {
                self.fleet.v[k] = 0.0;
                self.fleet.a[k] = 0.0;
            }
        }
    }

    /// Step 8: bodies that overlap (same side, consecutive in the index, also across a lane end, and
    /// passers against oncoming traffic).
    #[allow(clippy::needless_range_loop)]
    fn overlaps(&mut self) {
        for l in 0..self.road.lanes.len() {
            let (st, en) = (self.index.start[l] as usize, self.index.start[l + 1] as usize);
            for side in [false, true] {
                let mut prev = NONE;
                for k in st..en {
                    let j = self.index.order[k] as usize;
                    if self.opp[j] != side {
                        continue;
                    }
                    if prev != NONE {
                        let b = prev as usize;
                        if self.fleet.s[b] > self.fleet.s[j] - self.fleet.length[j] {
                            self.crash(j, b);
                        }
                    }
                    prev = j as VehId;
                }
            }
            // Last on this lane against the first on the next lane.
            let nx = self.road.lanes[l].next;
            if en > st && nx != NONE {
                let b = self.index.order[en - 1] as usize;
                let (ns, ne) = (self.index.start[nx as usize] as usize, self.index.start[nx as usize + 1] as usize);
                if ne > ns {
                    let j = self.index.order[ns] as usize;
                    let ll = self.road.lanes[l].length;
                    if j != b && !self.opp[b] && !self.opp[j] && self.fleet.s[b] > ll + self.fleet.s[j] - self.fleet.length[j] {
                        self.crash(j, b);
                    }
                }
            }
        }
        // Passers against oncoming vehicles.
        for i in 0..self.fleet.high {
            if !self.fleet.alive(i) || !self.opp[i] {
                continue;
            }
            let ln = *self.road.lane(self.fleet.lane[i]);
            if ln.oncoming == NONE {
                continue;
            }
            let lo = ln.oncoming_offset - self.fleet.s[i];
            let hi = lo + self.fleet.length[i];
            let (st, en) = (self.index.start[ln.oncoming as usize] as usize, self.index.start[ln.oncoming as usize + 1] as usize);
            for k in st..en {
                let j = self.index.order[k] as usize;
                if !self.opp[j] && self.fleet.s[j] > lo && self.fleet.s[j] - self.fleet.length[j] < hi {
                    self.crash(i, j);
                }
            }
        }
    }

    /// Step 9: waiting time, stuck timers, removal / revival, deadlock breaking.
    #[allow(clippy::needless_range_loop)]
    fn recovery(&mut self) {
        let dt = self.cfg.dt;
        for l in 0..self.road.lanes.len() {
            let (st, en) = (self.index.start[l] as usize, self.index.start[l + 1] as usize);
            // Front to back so a queue's legitimacy propagates from its head.
            for k in (st..en).rev() {
                let i = self.index.order[k] as usize;
                if !self.fleet.alive(i) || self.fleet.flags[i] & flag::PLAYER != 0 {
                    continue;
                }
                let crashed = self.fleet.flags[i] & flag::CRASHED != 0;
                let lid = self.leader_id[i];
                let queued = lid != NONE
                    && self.fleet.alive(lid as usize)
                    && (self.fleet.v[lid as usize] > STUCK_SPEED || self.legit[lid as usize]);
                self.legit[i] = !crashed && (self.held[i] || queued);
                if self.fleet.flags[i] & flag::WAITING != 0 {
                    self.fleet.wait_t[i] += dt;
                }
                self.fleet.stuck_t[i] = recover::update_stuck(&self.prm.recover, self.fleet.stuck_t[i], self.fleet.v[i], !self.legit[i], dt);
                let seen = self.fleet.flags[i] & flag::SEEN != 0;
                match recover::action(&self.prm.recover, self.fleet.stuck_t[i], seen, crashed) {
                    Recovery::None => {}
                    Recovery::Remove => {
                        self.kill(i);
                        push_ev(&mut self.events, Event::Removed { id: i as VehId, stuck: true });
                    }
                    Recovery::Revive => {
                        let id = i as VehId;
                        self.breaker.clear_wait(id);
                        for w in self.breaker.waits_for.iter_mut() {
                            if *w == id {
                                *w = NONE;
                            }
                        }
                        self.fleet.wait_t[i] = 0.0;
                        self.fleet.stuck_t[i] = 0.0;
                        self.fleet.flags[i] &= !(flag::CRASHED | flag::WAITING);
                        self.crash_with[i] = NONE;
                        self.permit[i] = true;
                        push_ev(&mut self.events, Event::Revived { id });
                    }
                }
            }
        }
        if let Some(id) = self.breaker.tick(dt, &self.fleet.wait_t) {
            let i = id as usize;
            if i < self.fleet.high && self.fleet.alive(i) {
                self.permit[i] = true;
                self.gap_used[i] = f32::INFINITY;
                self.breaker.clear_wait(id);
                push_ev(&mut self.events, Event::DeadlockBreak { id });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::DriverParams;
    use crate::road::{self, ConflictZone, Lane, SignalProgram};

    fn world(r: Road, cap: usize) -> World {
        World::new(r, cap, 7, Config::default())
    }

    fn caps(w: &World) -> Vec<usize> {
        let f = &w.fleet;
        vec![
            w.events.capacity(),
            w.scratch_a.capacity(),
            w.index.order.capacity(),
            w.index.start.capacity(),
            w.res.items.capacity(),
            w.breaker.waits_for.capacity(),
            w.aws.iter().map(|a| a.queue.capacity()).sum(),
            f.s.capacity(),
            f.v.capacity(),
            f.lane.capacity(),
            f.driver.capacity(),
            w.pos.capacity(),
            w.scratch_lane.capacity(),
            w.opp.capacity(),
            w.pass_state.capacity(),
            w.last_entry_t.capacity(),
        ]
    }

    fn crashes(w: &World) -> usize {
        w.events.iter().filter(|e| matches!(e, Event::Crash { .. })).count()
    }

    #[test]
    fn step_does_not_grow_any_buffer() {
        let mut w = world(road::ring(3, 1000.0, 30.0), 128);
        for k in 0..30 {
            let class = if k % 5 == 0 { VehClass::Truck } else { VehClass::Car };
            assert!(w.spawn((k % 3) as LaneId, (k / 3) as f32 * 95.0, 20.0, class).is_some());
        }
        let before = caps(&w);
        for _ in 0..1000 {
            w.step();
        }
        assert_eq!(caps(&w), before);
        assert_eq!(w.fleet.count_alive(), 30);
    }

    #[test]
    fn single_car_on_empty_ring_accelerates() {
        let mut w = world(road::ring(1, 1000.0, 30.0), 4);
        let id = w.spawn(0, 0.0, 0.0, VehClass::Car).unwrap();
        for _ in 0..100 {
            w.step();
        }
        let v = w.fleet.v[id as usize];
        assert!(v > 5.0, "{v}");
        assert!(w.fleet.a[id as usize] > 0.0);
    }

    #[test]
    fn vehicle_leaves_the_network_at_the_end_of_a_freeway() {
        let mut w = world(road::freeway(1, 300.0, 30.0), 4);
        w.spawn(0, 250.0, 20.0, VehClass::Car).unwrap();
        let mut removed = 0;
        for _ in 0..50 {
            w.step();
            removed += w.events.iter().filter(|e| matches!(e, Event::Removed { .. })).count();
        }
        assert_eq!(w.fleet.count_alive(), 0);
        assert_eq!(removed, 0);
    }

    #[test]
    fn leader_and_follower_across_the_ring_seam() {
        let mut w = world(road::ring(1, 200.0, 30.0), 4);
        let a = w.spawn(0, 190.0, 0.0, VehClass::Car).unwrap();
        assert_eq!(w.leader(a), None, "alone on the ring");
        let b = w.spawn(0, 10.0, 0.0, VehClass::Car).unwrap();
        let la = w.leader(a).unwrap();
        assert_eq!(la.id, b);
        assert!((la.gap - (10.0 + 200.0 - 190.0 - CAR_LENGTH)).abs() < 1e-3, "{}", la.gap);
        let lb = w.leader(b).unwrap();
        assert_eq!(lb.id, a);
        assert!((lb.gap - (190.0 - 10.0 - CAR_LENGTH)).abs() < 1e-3);
        let fb = w.follower(b).unwrap();
        assert_eq!(fb.id, a);
        assert!((fb.gap - la.gap).abs() < 1e-3);
    }

    #[test]
    fn leader_on_the_next_lane() {
        let mut r = road::freeway(1, 100.0, 30.0);
        let l2 = r.push(Lane::new(LaneKind::Through, 100.0, 30.0));
        r.lanes[0].next = l2;
        let mut w = world(r, 4);
        let a = w.spawn(0, 90.0, 0.0, VehClass::Car).unwrap();
        let b = w.spawn(l2, 30.0, 0.0, VehClass::Car).unwrap();
        let la = w.leader(a).unwrap();
        assert_eq!(la.id, b);
        assert!((la.gap - (10.0 + 30.0 - CAR_LENGTH)).abs() < 1e-3);
        let fb = w.follower(b).unwrap();
        assert_eq!(fb.id, a, "look-back continues onto the unique predecessor");
        assert!((fb.gap - la.gap).abs() < 1e-3);
    }

    #[test]
    fn overlapping_bodies_crash_once() {
        let mut w = world(road::freeway(1, 500.0, 30.0), 4);
        let sp = |s| Spawn {
            lane: 0,
            s,
            v: 0.0,
            class: VehClass::Car,
            length: CAR_LENGTH,
            mass: CAR_MASS,
            power: CAR_POWER,
            driver: DriverParams { v0_factor: 1.0, ..DriverParams::default() },
            player: false,
        };
        let a = w.fleet.spawn(sp(100.0)).unwrap() as usize;
        let b = w.fleet.spawn(sp(102.0)).unwrap() as usize;
        // Seen by the camera, so recovery keeps the wreck in place (plan §3.8).
        w.fleet.flags[a] |= flag::SEEN;
        w.fleet.flags[b] |= flag::SEEN;
        w.step();
        assert_eq!(crashes(&w), 1);
        for k in [a, b] {
            assert!(w.fleet.flags[k] & flag::CRASHED != 0);
            assert_eq!(w.fleet.v[k], 0.0);
        }
        w.step();
        assert_eq!(crashes(&w), 0, "one event per pair");
        assert_eq!(w.fleet.count_alive(), 2);
    }

    #[test]
    fn unseen_crash_is_cleared_by_recovery() {
        let mut w = world(road::freeway(1, 500.0, 30.0), 4);
        let sp = |s| Spawn {
            lane: 0,
            s,
            v: 0.0,
            class: VehClass::Car,
            length: CAR_LENGTH,
            mass: CAR_MASS,
            power: CAR_POWER,
            driver: DriverParams { v0_factor: 1.0, ..DriverParams::default() },
            player: false,
        };
        w.fleet.spawn(sp(100.0)).unwrap();
        w.fleet.spawn(sp(102.0)).unwrap();
        w.step();
        assert_eq!(crashes(&w), 1);
        let removed = w.events.iter().filter(|e| matches!(e, Event::Removed { stuck: true, .. })).count();
        assert_eq!(removed, 2);
        assert_eq!(w.fleet.count_alive(), 0);
    }

    #[test]
    fn spawn_rejects_a_spot_too_close() {
        let mut w = world(road::freeway(2, 1000.0, 30.0), 8);
        assert!(w.spawn(0, 100.0, 20.0, VehClass::Car).is_some());
        assert!(w.spawn(0, 110.0, 20.0, VehClass::Car).is_none());
        assert!(w.spawn(0, 92.0, 20.0, VehClass::Car).is_none());
        assert!(w.spawn(1, 100.0, 20.0, VehClass::Car).is_some(), "other lane is free");
        assert!(w.spawn(0, 200.0, 20.0, VehClass::Car).is_some());
        assert!(w.spawn(9, 0.0, 0.0, VehClass::Car).is_none(), "no such lane");
    }

    #[test]
    fn player_moves_only_by_script_and_changes_lane_on_command() {
        let mut w = world(road::freeway(2, 1000.0, 30.0), 4);
        let p = w.spawn_player(0, 0.0, 0.0).unwrap();
        assert!(w.fleet.flags[p as usize] & flag::PLAYER != 0);
        assert_eq!(w.fleet.length[p as usize], TRUCK_LENGTH);
        for _ in 0..10 {
            w.drive_player(p, 1.0, None, false);
            w.step();
        }
        assert!((w.fleet.v[p as usize] - 1.0).abs() < 1e-3);
        w.drive_player(p, 0.0, Some(1), true);
        w.step();
        assert_eq!(w.fleet.lane[p as usize], 1);
        assert!(w.events.iter().any(|e| matches!(e, Event::LaneChange { to: 1, signalled: true, .. })));
    }

    /// An AI that just cut in front of the player (rear gap 1 m) and is then hit: the contact is logged
    /// with both parties' lane-change record.
    fn cut_in_contact() -> (World, VehId, VehId) {
        let mut w = world(road::freeway(2, 2000.0, 30.0), 8);
        let pl = w.spawn_player(0, 80.0, 25.0).unwrap();
        let ai = w.spawn(0, 100.0, 10.0, VehClass::Car).unwrap();
        let k = ai as usize;
        w.fleet.since_lc[k] = 0.5;
        w.lc_from[k] = 1;
        w.lc_rear_gap[k] = 1.0;
        for _ in 0..100 {
            w.drive_player(pl, 3.0, None, false);
            w.step();
            if w.faults.len > 0 {
                break;
            }
        }
        (w, ai, pl)
    }

    #[test]
    fn player_contact_is_logged_with_the_lane_change_record() {
        let (w, ai, pl) = cut_in_contact();
        assert_eq!(w.faults.len, 1);
        let (c, _) = w.faults.entries()[0];
        let (p_ai, p_pl) = if c.a.id == ai { (c.a, c.b) } else { (c.b, c.a) };
        assert_eq!(p_pl.id, pl);
        assert!(p_pl.player && !p_ai.player);
        assert_eq!(p_ai.lc_from, 1);
        assert_eq!(p_ai.lc_rear_gap, 1.0);
        assert!(c.closing_v > 0.0);
        assert_eq!(c.zone, NONE);
    }

    #[test]
    fn cut_in_contact_blames_the_ai() {
        let (w, ai, _) = cut_in_contact();
        let (c, v) = w.faults.entries()[0];
        assert_eq!(v.rule, fault::FaultRule::UnsafeLaneChange);
        let ai_is_a = c.a.id == ai;
        assert_eq!(v.at_fault, if ai_is_a { fault::AtFault::A } else { fault::AtFault::B });
    }

    /// Approach (200 m, red signal) -> connector (20 m) -> exit.
    fn signal_road(green: f32) -> Road {
        let mut r = Road::default();
        let ap = r.push(Lane::new(LaneKind::Approach, 200.0, 15.0));
        let cn = r.push(Lane::new(LaneKind::Connector, 20.0, 10.0));
        let ex = r.push(Lane::new(LaneKind::Through, 300.0, 15.0));
        r.lanes[ap as usize].next = cn;
        r.lanes[cn as usize].next = ex;
        r.signals.push(SignalProgram { cycle: 1000.0, offset: 0.0, green, yellow: 0.0 });
        r.lanes[ap as usize].stop = StopControl::Signal(0);
        let mut z = ConflictZone { control: ZoneControl::Signal, n: 1, ..ConflictZone::default() };
        z.connectors[0] = cn;
        r.zones.push(z);
        r.lanes[ap as usize].zone = 0;
        r.lanes[cn as usize].zone = 0;
        r.sources.push(ap);
        r
    }

    #[test]
    fn red_light_holds_the_vehicle_as_a_legit_wait() {
        let mut w = world(signal_road(0.0), 4);
        // 4 m short of the line: the IDM creeps up to its jam distance and stops.
        let id = w.spawn(0, 196.0, 0.0, VehClass::Car).unwrap() as usize;
        for _ in 0..100 {
            w.step();
        }
        assert_eq!(w.fleet.lane[id], 0, "no entry on red");
        assert!(w.held[id] && w.legit[id]);
        assert!(w.fleet.flags[id] & flag::WAITING != 0);
        assert!(w.fleet.wait_t[id] > 2.0, "{}", w.fleet.wait_t[id]);
    }

    #[test]
    fn red_light_stops_a_moving_vehicle_before_the_line() {
        let mut w = world(signal_road(0.0), 4);
        let id = w.spawn(0, 0.0, 15.0, VehClass::Car).unwrap() as usize;
        for _ in 0..400 {
            w.step();
            assert!(!w.events.iter().any(|e| matches!(e, Event::RedRun { .. })));
        }
        assert_eq!(w.fleet.lane[id], 0);
        assert!(w.fleet.v[id] < 0.1);
        assert!(w.fleet.s[id] < 200.0 && w.fleet.s[id] > 190.0, "{}", w.fleet.s[id]);
    }

    #[test]
    fn green_light_lets_the_vehicle_enter_the_zone() {
        let mut w = world(signal_road(1000.0), 4);
        w.spawn(0, 180.0, 15.0, VehClass::Car).unwrap();
        let mut entered = false;
        for _ in 0..30 {
            w.step();
            entered |= w.events.iter().any(|e| matches!(e, Event::ZoneEnter { zone: 0, .. }));
            assert!(!w.events.iter().any(|e| matches!(e, Event::RedRun { .. })));
        }
        assert!(entered);
    }

    #[test]
    fn dense_three_lane_ring_has_no_crashes() {
        let mut w = world(road::ring(3, 1200.0, 30.0), 128);
        for k in 0..60 {
            let class = if k % 5 == 0 { VehClass::Truck } else { VehClass::Car };
            let v = 15.0 + (k % 7) as f32;
            assert!(w.spawn((k % 3) as LaneId, (k / 3) as f32 * 60.0, v, class).is_some(), "spawn {k}");
        }
        let mut n = 0;
        let mut lc = 0;
        for _ in 0..2000 {
            w.step();
            n += crashes(&w);
            lc += w.events.iter().filter(|e| matches!(e, Event::LaneChange { .. })).count();
        }
        assert_eq!(n, 0, "crashes");
        assert_eq!(w.fleet.count_alive(), 60);
        assert!(lc > 0, "MOBIL changed lanes");
    }
}
