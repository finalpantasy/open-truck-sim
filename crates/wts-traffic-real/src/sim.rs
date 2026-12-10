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
use crate::road::{Aspect, Lane, LaneKind, Movement, Road, StopControl, ZoneControl};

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
/// A left turner waiting in the box stops this far (m) short of the opposing path: half the 3.5 m lane
/// spacing of `road::four_way`, so its front is at the edge of the opposing lane.
const SNEAK_MARGIN: f32 = 1.75;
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
/// Overlaps across a lane end are checked for vehicles this close to it (m): longer than any body.
const TAIL_REACH: f32 = TRUCK_LENGTH + 5.0;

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
    /// Pass events (start, abort, done) always name a vehicle still in the world after the step.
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
    /// Up to two merging lanes (ramp / drop) that end into each lane.
    mergers: Vec<[LaneId; 2]>,
    /// Upstream lane of the same stream (a lane whose `next` is this one, not a junction connector).
    back: Vec<LaneId>,
    /// Every lane whose `next` or `next_alt` is this one (a lane with two or more is a merge point).
    preds: Vec<[LaneId; 4]>,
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
    /// Lane the vehicle entered its lane from at a lane end (its body may still reach back onto it); NONE after
    /// a spawn or a lateral move.
    tail_from: Vec<LaneId>,
    /// The permit came from a gap taken while rolling (`Entry::Rolling`): rechecked until the line.
    roll_permit: Vec<bool>,
    /// Permitted signal left that pulls into the box at the head of its queue to wait for a gap there
    /// (`sneak_go` on the approach, `sneak` once on the connector; HCM 6th ed. ch. 19 "sneakers").
    sneak_go: Vec<bool>,
    sneak: Vec<bool>,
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
        let mut mergers = vec![[NONE; 2]; lanes];
        for (k, ln) in road.lanes.iter().enumerate() {
            if ln.merge_into != NONE && matches!(ln.kind, LaneKind::OnRamp | LaneKind::Drop) {
                let m = &mut mergers[ln.merge_into as usize];
                if let Some(slot) = m.iter_mut().find(|x| **x == NONE) {
                    *slot = k as LaneId;
                }
            }
        }
        let mut back = vec![NONE; lanes];
        for (k, ln) in road.lanes.iter().enumerate() {
            if ln.next != NONE && ln.kind != LaneKind::Connector && back[ln.next as usize] == NONE {
                back[ln.next as usize] = k as LaneId;
            }
        }
        let mut preds = vec![[NONE; 4]; lanes];
        for (k, ln) in road.lanes.iter().enumerate() {
            for nx in std::iter::once(ln.next).chain(ln.next_alt) {
                if nx != NONE
                    && let Some(slot) = preds[nx as usize].iter_mut().find(|x| **x == NONE || **x == k as LaneId)
                {
                    *slot = k as LaneId;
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
            mergers,
            back,
            preds,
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
            tail_from: vec![NONE; n],
            roll_permit: vec![false; n],
            sneak_go: vec![false; n],
            sneak: vec![false; n],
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
        self.tail_from[i] = NONE;
        self.roll_permit[i] = false;
        self.sneak_go[i] = false;
        self.sneak[i] = false;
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
        // A vehicle that left the network (lane end) or was removed this step is gone: its pass events go
        // with it, so every Pass* event names a vehicle still in the world (readers look up its lane).
        let fleet = &self.fleet;
        self.events.retain(|e| match *e {
            Event::PassStart { id } | Event::PassAbort { id } | Event::PassDone { id } => fleet.alive(id as usize),
            _ => true,
        });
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
            // A vehicle that left this lane onto another successor and still reaches back across the lane end.
            if let Some(t) = self.tail_across(l, nx, base, opp) {
                if t.id == skip {
                    break;
                }
                if !(n == 1 && out[0].is_some_and(|o| o.id == t.id)) {
                    out[n] = Some(t);
                    n += 1;
                    if n == 2 {
                        break;
                    }
                }
            }
            if nx == NONE {
                break;
            }
            l = nx;
            k0 = 0;
        }
        (out[0], out[1])
    }

    /// The first vehicle on a successor of lane `l` other than `nx` that entered it from `l` and whose rear is
    /// still behind that lane's start, i.e. on the end of `l` (a truck turning off ahead of a vehicle going on).
    /// `base` = distance from the scan point to the end of `l`; the gap is to that vehicle's rear.
    fn tail_across(&self, l: LaneId, nx: LaneId, base: f32, opp: bool) -> Option<Neighbor> {
        let f = &self.fleet;
        let ln = self.road.lane(l);
        let mut best: Option<Neighbor> = None;
        for x in std::iter::once(ln.next).chain(ln.next_alt) {
            if x == NONE || x == nx {
                continue;
            }
            let Some(&id) = self.index.on_lane(x).iter().find(|&&id| self.opp[id as usize] == opp) else { continue };
            let j = id as usize;
            let rear = f.s[j] - f.length[j];
            if self.tail_from[j] == l && rear < 0.0 && best.is_none_or(|b| base + rear < b.gap) {
                best = Some(self.nb(j, base + rear));
            }
        }
        best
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
        if !opp && let Some(n) = self.merge_leader(i) {
            a = a.min(self.follow(i, &ego, Some(&n), None));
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

    /// Hold `i` at its line. A held vehicle has no priority to enter (a green taken earlier ends with the
    /// yellow or red that holds it), so merge-leader scans (`committed`) no longer treat it as entering.
    fn hold(&mut self, i: usize, gap: f32) -> Option<f32> {
        self.held[i] = true;
        self.prio[i] = false;
        Some(gap)
    }

    /// Step 2: stop lines. Returns the distance to a line acting as a stopped virtual leader.
    fn stop_line(&mut self, i: usize) -> Option<f32> {
        let lane = self.fleet.lane[i];
        let ln = *self.road.lane(lane);
        let (s, v) = (self.fleet.s[i], self.fleet.v[i]);
        let dist = ln.length - s;
        if self.sneak[i] {
            return self.box_wait(i);
        }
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
            // A gap taken while rolling up (up to `ROLL_ZONE` before the line) is accepted once (HCM 6th ed.
            // ch. 19-20: the critical gap is the decision). Before the point of no return (the driver can
            // still stop comfortably before the line) it is dropped only if it has closed: a conflicting
            // vehicle now arrives before `i` can clear (a queue released behind an opposing left turn). A gap
            // that merely shrinks as time passes stays taken; past the point of no return the turner goes.
            let b = self.fleet.driver[i].b_comf.max(0.1);
            let red = matches!(ln.stop, StopControl::Signal(k) if self.road.signals[k as usize].aspect(self.t) == Aspect::Red);
            // A permit taken before the red does not cover entering on red while the driver can still stop
            // comfortably (UVC 11-202(c)): it is dropped and the red decides.
            let red_stop = red && v * v < 2.0 * b * dist;
            if !red_stop && !(self.roll_permit[i] && v * v < 2.0 * b * dist) {
                return None;
            }
            if !red_stop && !self.gap_closed(i, nx, dist) {
                return None;
            }
            self.permit[i] = false;
            self.roll_permit[i] = false;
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
                        let r = self.gap_entry(i, Entry::Rolling, dist, nx, mv);
                        if r.is_some() && dist <= STOP_ZONE && self.sneak_ok(i, nx, z) {
                            // No gap yet: the first left turner pulls into the box and waits there.
                            self.held[i] = false;
                            self.permit[i] = true;
                            self.roll_permit[i] = false;
                            self.sneak_go[i] = true;
                            self.gap_used[i] = f32::INFINITY;
                            return None;
                        }
                        return r;
                    }
                    if z != NONE && let Some(b) = self.box_yield(i, nx, z, dist) {
                        self.breaker.set_wait(i as VehId, b);
                        return self.hold(i, dist);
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
                    // A choice to go made on yellow covers the yellow only: a vehicle still short of its line
                    // that can stop comfortably at red must stop (UVC 11-202(c)); it may still run the red.
                    let b = p.b_comf.max(0.1);
                    if self.sig_dec[i] == 2 && (v * v < 2.0 * b * dist || v < STOP_V) {
                        self.sig_dec[i] = 0;
                    }
                    if self.sig_dec[i] != 2 && self.sig_dec[i] < 3 && dist / v.max(0.1) <= RED_DECIDE_T {
                        let into = (self.t - sp.offset).rem_euclid(sp.cycle) - sp.green - sp.yellow;
                        let run = p.red_runner && conflict::runs_red(&self.prm.conflict, &mut self.rng, &p, into);
                        self.sig_dec[i] = if run { 4 } else { 3 };
                    }
                }
            }
            if matches!(self.sig_dec[i], 2 | 4) {
                // A left turn chosen on yellow (or red) still yields to oncoming traffic that constitutes an
                // immediate hazard (UVC 11-402): the same rolling gap acceptance as on green.
                if matches!(mv, Movement::MajorLeft | Movement::MinorLeft) && z != NONE {
                    let r = self.gap_entry(i, Entry::Rolling, dist, nx, mv);
                    if r.is_some() {
                        return r;
                    }
                }
                // Entering on yellow (or running the red) still yields to a vehicle lawfully within the
                // intersection, such as a left turner clearing from the box (UVC 11-202(a)1 and (b)), while it
                // can still stop comfortably; the choice to go stays (`sig_dec`) and is rechecked next step.
                if z != NONE && let Some(b) = self.box_yield(i, nx, z, dist) {
                    self.breaker.set_wait(i as VehId, b);
                    return self.hold(i, dist);
                }
                self.permit[i] = true;
                self.roll_permit[i] = false;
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
            self.roll_permit[i] = false;
            self.gap_used[i] = f32::INFINITY;
            return None;
        }
        if let Some(b) = self.box_blocker(i, cn) {
            self.breaker.set_wait(i as VehId, b);
            return self.hold(i, dist);
        }
        let (gap_t, blocker, _) = self.conflict_time(i, z, ci, mode != Entry::AllWay);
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
            // HCM critical gaps are measured at the entry line, where the paths meet; here each conflict
            // point lies `cross_s` into the connector, so the gap must also be one the vehicle can use, against
            // every conflicting stream at its own crossing (`streams_clear`).
            conflict::accept(gap_t, thr) && self.streams_clear(i, cn, z, ci, dist, true)
        };
        if ok {
            self.permit[i] = true;
            self.prio[i] = mode == Entry::AllWay;
            self.roll_permit[i] = mode == Entry::Rolling;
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

    /// A gap taken while rolling has closed: a conflicting vehicle (a new one, or the same one arriving
    /// sooner) now reaches the conflict point before `i` can use it (`conflict_clear`). The critical gap is
    /// not re-applied: the remaining gap shrinks with time by construction.
    fn gap_closed(&self, i: usize, cn: LaneId, dist: f32) -> bool {
        let z = self.road.lane(self.fleet.lane[i]).zone;
        let ci = self.conn_idx[cn as usize];
        if z == NONE || ci == u8::MAX {
            return false;
        }
        !self.streams_clear(i, cn, z, ci, dist, true)
    }

    /// `i` clears every conflicting stream at that stream's own crossing point: for each conflicting
    /// connector, the first vehicle to reach its crossing with `cn` (`conflict_time` on that connector
    /// alone) must find `conflict_clear`. The nearest vehicle overall is not enough: a crossing further
    /// into the box takes longer to clear, so a later vehicle there can still meet `i` (a minor through
    /// movement crosses the near major lane first and the far one about 7 m later; HCM 6th ed. ch. 20
    /// two-way stop: the minor vehicle crosses both major streams). No allocation.
    fn streams_clear(&self, i: usize, cn: LaneId, z: u32, ci: u8, dist: f32, feeders: bool) -> bool {
        let zone = &self.road.zones[z as usize];
        for k in 0..zone.n as usize {
            if (zone.conflicts[ci as usize] >> k) & 1 == 0 || zone.connectors[k] == NONE {
                continue;
            }
            let (t_k, j_k, _) = self.conflict_time_in(i, z, ci, feeders, k);
            if j_k != NONE && !self.conflict_clear(i, cn, z, ci, k, j_k, t_k, dist) {
                return false;
            }
        }
        true
    }

    /// Where a permitted left turner waits in the box on connector `cn` (slot `ci` of zone `z`): short of
    /// the first crossing with a movement released by the same signal program (the opposing flow), by
    /// `SNEAK_MARGIN`. Infinite when no such crossing exists.
    fn sneak_point(&self, cn: LaneId, z: u32, ci: u8) -> f32 {
        let zone = &self.road.zones[z as usize];
        let fd = self.feeder[cn as usize];
        let prog = if fd == NONE { None } else if let StopControl::Signal(k) = self.road.lane(fd).stop { Some(k) } else { None };
        let mut w = f32::INFINITY;
        for k in 0..zone.n as usize {
            let cj = zone.connectors[k];
            if (zone.conflicts[ci as usize] >> k) & 1 == 0 || cj == NONE {
                continue;
            }
            let fj = self.feeder[cj as usize];
            if fj != NONE && prog.is_some() && matches!(self.road.lane(fj).stop, StopControl::Signal(q) if Some(q) == prog) {
                w = w.min(zone.cross_s[ci as usize][k]);
            }
        }
        w - SNEAK_MARGIN
    }

    /// The head left turner at a green may pull into the box (HCM 6th ed. ch. 19 permitted left: turners
    /// waiting in the intersection clear at the end of the green, when the opposing flow stops): its
    /// connector is empty (one waits at a time), the far side has room (`box_blocker`), and its whole body
    /// fits between the line and the waiting point.
    fn sneak_ok(&self, i: usize, cn: LaneId, z: u32) -> bool {
        let ci = self.conn_idx[cn as usize];
        if ci == u8::MAX || !self.index.on_lane(cn).is_empty() || self.box_blocker(i, cn).is_some() {
            return false;
        }
        let w = self.sneak_point(cn, z, ci);
        w.is_finite() && w >= self.fleet.length[i]
    }

    /// On a green, yield to a vehicle lawfully within the intersection (UVC 11-202(a)1): a vehicle already
    /// on a conflicting connector (a left turner clearing from the box) that is not past the crossing before
    /// `i` gets there, when `i` cannot clear ahead of it (`conflict_clear`) and can still stop comfortably
    /// before its line. Returns that vehicle.
    fn box_yield(&self, i: usize, cn: LaneId, z: u32, dist: f32) -> Option<VehId> {
        let ci = self.conn_idx[cn as usize];
        let v = self.fleet.v[i];
        let b = self.fleet.driver[i].b_comf.max(0.1);
        if ci == u8::MAX || v * v >= 2.0 * b * dist {
            return None;
        }
        let (t_j, j, k) = self.conflict_time(i, z, ci, false);
        if j == NONE || self.sneak_waiting(j as usize) {
            // A left turner still waiting in the box (no gap yet, its phase still green) is not moving into
            // the path.
            return None;
        }
        let zone = &self.road.zones[z as usize];
        let ju = j as usize;
        // `j` clears the crossing (its rear past it) before `i` can reach it at full acceleration: no conflict.
        let t_clear = self.reach_t(ju, (zone.cross_s[k][ci as usize] - self.fleet.s[ju] + self.fleet.length[ju]).max(0.0));
        let a_i = self.fleet.driver[i].a_max.max(0.1);
        let d_i = dist + zone.cross_s[ci as usize][k];
        let t_i = ((v * v + 2.0 * a_i * d_i).sqrt() - v) / a_i;
        if t_clear <= t_i || self.conflict_clear(i, cn, z, ci, k, j, t_j, dist) {
            return None;
        }
        Some(j)
    }

    /// The aspect of the signal on the approach `i` came from (a left turner waiting in the box).
    fn own_aspect(&self, i: usize) -> Option<Aspect> {
        let from = self.tail_from[i];
        if from == NONE {
            return None;
        }
        match self.road.lane(from).stop {
            StopControl::Signal(k) => Some(self.road.signals[k as usize].aspect(self.t)),
            _ => None,
        }
    }

    /// A left turner waiting in the box for a gap while its own phase is still green (not yet clearing).
    fn sneak_waiting(&self, j: usize) -> bool {
        self.sneak[j] && !self.permit[j] && self.own_aspect(j) == Some(Aspect::Green)
    }

    /// A left turner waiting in the box: gap acceptance from where it stands (same critical gap as at the
    /// line); it waits as a stopped virtual leader at its waiting point. Opposing vehicles held by their
    /// yellow or red no longer have the right to enter (`conflict_time`), so the gap opens at the end of
    /// the green and it clears then; once its own signal is red it clears without a gap.
    fn box_wait(&mut self, i: usize) -> Option<f32> {
        let cn = self.fleet.lane[i];
        let z = self.road.lane(cn).zone;
        let ci = self.conn_idx[cn as usize];
        if self.permit[i] || z == NONE || ci == u8::MAX {
            return None;
        }
        if self.own_aspect(i) == Some(Aspect::Red) {
            // Its phase is over: a left turner still in the box is lawfully within the intersection and
            // clears (UVC 11-202(a)1; HCM 6th ed. ch. 19 sneakers); cross traffic yields to it (`box_yield`).
            self.permit[i] = true;
            self.gap_used[i] = f32::INFINITY;
            self.breaker.clear_wait(i as VehId);
            return None;
        }
        let s = self.fleet.s[i];
        let w = self.sneak_point(cn, z, ci);
        let (gap_t, blocker, _) = self.conflict_time(i, z, ci, true);
        let p = self.fleet.driver[i];
        let heavy = self.fleet.class[i] == VehClass::Truck;
        let mv = self.road.lane(cn).movement;
        let crit = self.models.gap.critical_gap(&self.prm, mv, heavy, 0.0, &p, self.fleet.wait_t[i]);
        if conflict::accept(gap_t, crit) && self.streams_clear(i, cn, z, ci, -s, true) {
            self.permit[i] = true;
            self.gap_used[i] = gap_t;
            self.breaker.clear_wait(i as VehId);
            return None;
        }
        if blocker != NONE {
            self.breaker.set_wait(i as VehId, blocker);
        }
        if w.is_finite() { self.hold(i, (w - s).max(0.0)) } else { None }
    }

    /// Time (s) until the nearest conflicting vehicle reaches the crossing with connector `ci` of zone
    /// `z` (0 when one occupies it), and who it is. `feeders` adds vehicles still on the lanes feeding
    /// the conflicting connectors that have the right to enter.
    fn conflict_time(&self, i: usize, z: u32, ci: u8, feeders: bool) -> (f32, VehId, usize) {
        self.conflict_time_in(i, z, ci, feeders, usize::MAX)
    }

    /// `conflict_time` over conflicting connector slot `only` alone (`usize::MAX`: all of them).
    fn conflict_time_in(&self, i: usize, z: u32, ci: u8, feeders: bool, only: usize) -> (f32, VehId, usize) {
        let f = &self.fleet;
        let zone = &self.road.zones[z as usize];
        let mut best = f32::INFINITY;
        let mut who = NONE;
        let mut wk = 0;
        for k in 0..zone.n as usize {
            if (zone.conflicts[ci as usize] >> k) & 1 == 0 || (only != usize::MAX && k != only) {
                continue;
            }
            let cj = zone.connectors[k];
            if cj == NONE {
                continue;
            }
            let x = zone.cross_s[k][ci as usize];
            // A merge point at the end of `cj` (a roundabout entry joining the ring): a vehicle on `cj` whose
            // route leaves there (exits before the entry) never reaches the entry's path. HCM 6th ed. ch. 22
            // counts as conflicting flow only the circulating flow passing in front of the entry.
            let merge_end = x >= self.road.lane(cj).length - 0.5;
            let my_next = self.road.lane(zone.connectors[ci as usize]).next;
            for &id in self.index.on_lane(cj) {
                let j = id as usize;
                if j == i || f.s[j] - f.length[j] >= x {
                    continue;
                }
                if merge_end && my_next != NONE && self.intended(j) != my_next {
                    continue;
                }
                let t = if f.s[j] >= x { 0.0 } else { self.reach_t(j, x - f.s[j]) };
                if t < best {
                    best = t;
                    who = id;
                    wk = k;
                }
            }
            let mut fl = self.feeder[cj as usize];
            if !feeders {
                continue;
            }
            // Walk back along the conflicting stream until LOOK_AHEAD: a gap is judged against the
            // whole critical gap (HCM tc about 5 s, 50 m at roundabout speed), not just one short feeder
            // lane (a roundabout ring piece is about 28 m). Past the first hop the stream is assumed to
            // continue to the crossing (no route knowledge), and uncontrolled lanes always have the right.
            let mut base = x;
            for hop in 0..MAX_HOPS {
                if fl == NONE || base > LOOK_AHEAD {
                    break;
                }
                let fln = self.road.lane(fl);
                let mut seen = false;
                for &id in self.index.on_lane(fl).iter().rev() {
                    let j = id as usize;
                    if j == i || self.opp[j] || (hop == 0 && self.intended(j) != cj) {
                        continue;
                    }
                    let has_right = match fln.stop {
                        StopControl::None => true,
                        // On yellow, a vehicle that can no longer stop comfortably before its line enters
                        // lawfully (UVC 11-202(b): yellow warns, it does not forbid entry), so a left turner
                        // waiting in the box (HCM 6th ed. ch. 19 sneaker) still yields to it.
                        StopControl::Signal(sg) => match self.road.signals[sg as usize].aspect(self.t) {
                            Aspect::Green => true,
                            // A vehicle that has already chosen to go (`sig_dec` 2 on yellow, 4 running the
                            // red) has the right too, even before its own line check sets its permit this step.
                            Aspect::Yellow => {
                                self.permit[j]
                                    || self.sig_dec[j] == 2
                                    || f.v[j] * f.v[j] >= 2.0 * f.driver[j].b_comf.max(0.1) * (fln.length - f.s[j])
                            }
                            Aspect::Red => self.permit[j] || matches!(self.sig_dec[j], 2 | 4),
                        },
                        _ => self.permit[j],
                    };
                    let d = fln.length - f.s[j] + base;
                    if has_right && d <= LOOK_AHEAD {
                        let t = self.reach_t(j, d);
                        if t < best {
                            best = t;
                            who = id;
                            wk = k;
                        }
                    }
                    seen = true;
                    break;
                }
                if seen || fln.stop != StopControl::None {
                    break;
                }
                base += fln.length;
                fl = self.back[fl as usize];
            }
            // Other connectors joining `cj` before the crossing (the upstream roundabout entry joining the
            // ring piece in front of this entry): their vehicles become circulating flow before they pass
            // this entry, so they are conflicting flow too (HCM 6th ed. ch. 22: the conflicting flow is
            // every vehicle circulating in front of the entry). `feeder` follows one predecessor only.
            if let Some((t, id)) = self.joining_first(i, cj, x)
                && t < best
            {
                best = t;
                who = id;
                wk = k;
            }
        }
        (best, who, wk)
    }

    /// The first vehicle bound for `cj` on a connector joining it other than its `feeder`, or committed to
    /// that connector on the lane before it (`committed`: past or allowed past its own line), and its time
    /// to reach `x` m into `cj` (`reach_t`). None past `LOOK_AHEAD`. No allocation.
    fn joining_first(&self, i: usize, cj: LaneId, x: f32) -> Option<(f32, VehId)> {
        let f = &self.fleet;
        let mut best: Option<(f32, VehId)> = None;
        for &p in &self.preds[cj as usize] {
            if p == NONE || p == self.feeder[cj as usize] || self.road.lane(p).kind != LaneKind::Connector {
                continue;
            }
            let pl = self.road.lane(p);
            let mut found = None;
            if let Some(&id) = self.index.on_lane(p).iter().rev().find(|&&id| id as usize != i && !self.opp[id as usize]) {
                found = Some((id, pl.length - f.s[id as usize] + x));
            } else if self.pred[p as usize] != NONE {
                let q = self.pred[p as usize];
                let ql = self.road.lane(q);
                for &id in self.index.on_lane(q).iter().rev() {
                    let j = id as usize;
                    if j == i || self.opp[j] || self.intended(j) != p {
                        continue;
                    }
                    if self.committed(j, ql) {
                        found = Some((id, ql.length - f.s[j] + pl.length + x));
                    }
                    break;
                }
            }
            if let Some((id, d)) = found
                && d <= LOOK_AHEAD
            {
                let t = self.reach_t(id as usize, d);
                if best.is_none_or(|(b, _)| t < b) {
                    best = Some((t, id));
                }
            }
        }
        best
    }

    /// Can vehicle `i`, `dist` m before the line of connector `cn`, use a gap of `t_j` s before the conflicting
    /// vehicle `j` (on connector slot `k` of zone `z`) reaches the conflict point? Its own run there is the
    /// free-road IDM acceleration from its current speed (what it will do once it goes; Treiber, Hennecke,
    /// Helbing 2000). A crossing needs its rear past the point before `j` arrives. A merge (both paths end
    /// at the point) needs `j` to keep MOBIL's safe braking behind it at the moment it arrives
    /// (`MergeParams::b_safe`, Kesting, Treiber, Helbing 2007). No allocation.
    #[allow(clippy::too_many_arguments)]
    fn conflict_clear(&self, i: usize, cn: LaneId, z: u32, ci: u8, k: usize, j: VehId, t_j: f32, dist: f32) -> bool {
        let zone = &self.road.zones[z as usize];
        let x = zone.cross_s[ci as usize][k];
        let merge = x >= self.road.lane(cn).length - 0.5;
        let len = self.fleet.length[i];
        // `dist` is negative for a vehicle already past its line (a left turner waiting in the box).
        let target = (dist + x).max(0.0) + if merge { 0.0 } else { len };
        let mut ego = Ego { v0: self.v0(i, cn), ..self.ego(i) };
        let dt = self.cfg.dt;
        let (mut d, mut t) = (0.0f32, 0.0f32);
        while d < target {
            if t > t_j {
                return false;
            }
            let a = self.follow(i, &ego, None, None);
            let vn = (ego.v + a * dt).max(0.0);
            d += 0.5 * (ego.v + vn) * dt;
            ego.v = vn;
            t += dt;
            if t > 120.0 {
                return false;
            }
        }
        if !merge {
            return t <= t_j;
        }
        let jj = j as usize;
        // Its distance to the point and speed when `i` arrives, on the run `conflict_time` timed.
        let (d_tj, _) = self.run_for(jj, t_j);
        let (d_t, v_t) = self.run_for(jj, t);
        let gap = d_tj - d_t - len;
        if gap <= 0.0 {
            return false;
        }
        let lead = Neighbor { id: i as VehId, gap, v: ego.v, a: 0.0, class: self.fleet.class[i], length: len };
        let ej = Ego { v: v_t, v0: self.v0(jj, self.fleet.lane[jj]), ..self.ego(jj) };
        self.follow(jj, &ej, Some(&lead), None) >= -self.prm.merge.b_safe
    }

    /// The earliest run vehicle `j` can make to a conflict point: from its present speed (floored at
    /// `GAP_V_MIN`) at full IDM acceleration `a_max` up to its desired speed, then constant. IDM never
    /// accelerates harder than `a_max` (Treiber, Hennecke, Helbing 2000), and HCM 6th ed. ch. 19-20 gaps
    /// are the actual arrival headways at the conflict point, so a queue moving off on green is timed by
    /// where it will be, not by its present speed (a constant-speed guess puts a car pulling away at 1 m/s
    /// 15 m out 15 s away; it arrives in about 4). A vehicle that cannot go (`blocked`: it, or a vehicle
    /// ahead of it on its lane, is held at a line) keeps the constant-speed time: it arrives only after
    /// the vehicle holding it, which has its own gap to find. Returns (speed, acceleration, top speed).
    fn run_profile(&self, j: usize) -> (f32, f32, f32) {
        let f = &self.fleet;
        let v = f.v[j].max(GAP_V_MIN);
        let lane = f.lane[j];
        let top = if lane == NONE { v } else { self.v0(j, lane) }.max(v);
        let a = if self.blocked(j) { 0.0 } else { f.driver[j].a_max.max(0.1) };
        (v, a, top)
    }

    /// Vehicle `j`, or one of the leaders ahead of it on its own lane, is held at a line this step.
    fn blocked(&self, j: usize) -> bool {
        let f = &self.fleet;
        let mut k = j;
        for _ in 0..64 {
            if self.held[k] {
                return true;
            }
            let ld = self.leader_id[k];
            if ld == NONE || !f.alive(ld as usize) || f.lane[ld as usize] != f.lane[j] {
                return false;
            }
            k = ld as usize;
        }
        false
    }

    /// Time (s) for `j` to cover `d` m on its run (`run_profile`).
    fn reach_t(&self, j: usize, d: f32) -> f32 {
        let (v, a, top) = self.run_profile(j);
        if a < 1e-3 {
            return d / v;
        }
        let d_acc = (top * top - v * v) / (2.0 * a);
        if d <= d_acc {
            ((v * v + 2.0 * a * d).sqrt() - v) / a
        } else {
            (top - v) / a + (d - d_acc) / top
        }
    }

    /// Distance (m) and speed of `j` after `t` s of its run (`run_profile`).
    fn run_for(&self, j: usize, t: f32) -> (f32, f32) {
        let (v, a, top) = self.run_profile(j);
        let t_acc = if a < 1e-3 { 0.0 } else { (top - v) / a };
        if t <= t_acc {
            (v * t + 0.5 * a * t * t, v + a * t)
        } else {
            (v * t_acc + 0.5 * a * t_acc * t_acc + top * (t - t_acc), top)
        }
    }

    /// Merge points ahead (a lane fed by two or more lanes: a roundabout entry joining the ring, junction
    /// connectors that exit into one lane): the vehicle on another feeding lane that will be directly
    /// ahead of `i` once both are past the point, as a leader projected across it (gap = the difference
    /// of the two distances to the point minus its length). The leader and follower scans follow lane
    /// successors only, so without this two vehicles bound for one merge point do not see each other
    /// until one has passed it. Source: SUMO's junction model, which follows vehicles on merging foe
    /// lanes as "link leaders" at their projected distance (Krajzewicz et al. 2012, "Recent Development
    /// and Applications of SUMO"; open source MSLink::getLeaderInfo). Committed vehicles only: one still
    /// behind its stop or yield line is governed by the line rules there. Up to 3 merge points within
    /// `LOOK_AHEAD`; the nearest point with such a vehicle decides. No allocation.
    fn merge_leader(&self, i: usize) -> Option<Neighbor> {
        let f = &self.fleet;
        let mut from = f.lane[i];
        let ln = self.road.lane(from);
        // A vehicle before its line that has not been let through (held, or waiting for a gap) keeps to the
        // line rules; one with the right of way (green or major-road priority, no control) follows the merging foe
        // ahead like any other leader, so a fast turner sees the other vehicle bound for its exit lane
        // before it reaches the short connector.
        if ln.kind == LaneKind::Approach && !(self.prio[i] || ln.stop == StopControl::None) {
            return None;
        }
        let mut d_i = ln.length - f.s[i];
        let mut m = self.intended(i);
        for _ in 0..3 {
            if m == NONE || d_i > LOOK_AHEAD {
                return None;
            }
            let mut best: Option<Neighbor> = None;
            for &p in &self.preds[m as usize] {
                if p == NONE || p == from {
                    continue;
                }
                if let Some(n) = self.foe_ahead(i, p, m, d_i)
                    && best.is_none_or(|b| n.gap < b.gap)
                {
                    best = Some(n);
                }
            }
            if best.is_some() {
                return best;
            }
            d_i += self.road.lane(m).length;
            from = m;
            m = self.road.lane(m).next;
        }
        None
    }

    /// Past its line or allowed to pass it (permit, priority, no control).
    fn committed(&self, j: usize, ln: &Lane) -> bool {
        self.permit[j] || self.prio[j] || ln.stop == StopControl::None
    }

    /// On lane `p` feeding merge lane `m`: the vehicle bound for `m` whose front is nearest the merge point
    /// while still nearer than `d_i` (the merged-order predecessor of `i`). The lane before `p` counts too
    /// when `p` is a junction connector (its committed vehicles are farther from the point than all on `p`).
    fn foe_ahead(&self, i: usize, p: LaneId, m: LaneId, d_i: f32) -> Option<Neighbor> {
        let f = &self.fleet;
        let pl = self.road.lane(p);
        let q = self.pred[p as usize];
        if q != NONE && pl.kind == LaneKind::Connector && pl.length < d_i && pl.next == m {
            let ql = self.road.lane(q);
            let base = ql.length + pl.length;
            let g = self.index.on_lane(q);
            let k = g.partition_point(|&id| f.s[id as usize] <= base - d_i);
            for &id in &g[k..] {
                let j = id as usize;
                if j == i || self.opp[j] || self.intended(j) != p || !self.committed(j, ql) {
                    continue;
                }
                return Some(self.nb(j, d_i - (base - f.s[j]) - f.length[j]));
            }
        }
        let g = self.index.on_lane(p);
        let k = g.partition_point(|&id| f.s[id as usize] <= pl.length - d_i);
        for &id in &g[k..] {
            let j = id as usize;
            // A left turner waiting in the box for a gap (`sneak` without a permit) yields to the opposing
            // flow, right turners included (UVC 11-401): it does not reach the merge point ahead of `i`.
            if j == i || self.opp[j] || self.intended(j) != m || self.sneak_waiting(j) {
                continue;
            }
            return Some(self.nb(j, d_i - (pl.length - f.s[j]) - f.length[j]));
        }
        None
    }

    /// Do not block the box: the vehicle that stops `i` from clearing the junction, if any.
    fn box_blocker(&self, i: usize, cn: LaneId) -> Option<VehId> {
        let f = &self.fleet;
        let need = f.length[i] + f.driver[i].s0;
        let cl = self.road.lane(cn);
        let first = |l: LaneId| self.index.on_lane(l).iter().copied().find(|&id| !self.opp[id as usize]);
        // Room is counted beyond the box only (UVC 11-1203 / MUTCD 3B.17 "do not block the intersection":
        // enter only with space for the whole vehicle on the far side). The connector is the box.
        let (space, j) = if let Some(j) = first(cn) {
            (f.s[j as usize] - f.length[j as usize] - cl.length, j)
        } else {
            if cl.next == NONE {
                return None;
            }
            let j = first(cl.next)?;
            (f.s[j as usize] - f.length[j as usize], j)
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
            // merge.rs convention: lag.gap runs from the merger's projected FRONT to the lag's front, so it
            // includes the merger's own length (merge.rs subtracts it).
            let lag = self.scan_behind(m, sp, None, i as VehId, false).map(|(j, d)| self.nb(j as usize, d));
            let view = MergeView { v, len, dist_to_end, lead, lag, zipper: ln.kind == LaneKind::Drop };
            match merge::ramp_decision(&self.prm.merge, &view, &p) {
                MergeAction::Go => {
                    let mut clear = lead.is_none_or(|n| n.gap > 0.0) && lag.is_none_or(|n| n.gap - len > 0.0);
                    // The lag answers the merge after its reaction time (see `follower_after_reaction`).
                    if clear && let Some(n) = lag.filter(|n| n.id != NONE) {
                        let e = Ego { v0: self.v0(i, m), ..self.ego(i) };
                        let a_i = self.follow(i, &e, lead.as_ref(), None);
                        clear = self.follower_after_reaction(i, n.id as usize, n.gap - len, a_i, m) >= -self.prm.merge.b_safe;
                    }
                    if clear && self.parity_ok(leftward) && !self.player_blocks(i, m, sp) {
                        self.pend_rear_gap[i] = lag.map_or(f32::INFINITY, |n| n.gap - len);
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
        // Through lane: a merger on a lane that ends into this one (found from `merge_into`, not from the
        // through lane's left/right: an on-ramp is not a neighbour of the lane it joins).
        for r in self.mergers[lane as usize] {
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
            // The new follower answers a cut-in only after its brake reaction time (`react`: it keeps its
            // present acceleration meanwhile). MOBIL's safety test assumes an instant answer (Kesting,
            // Treiber, Helbing 2007), so it is also applied to the state after the follower's median
            // expected-event reaction time (Green 2000 via `DriverTable::reaction_expected`), with this
            // vehicle at its new-lane acceleration (human driver model, Treiber, Kesting, Helbing 2006).
            // In a lane that ends (drop, ramp) the merge model may hold this vehicle back at up to its
            // comfortable deceleration (`MergeAction::Adjust` is clamped to -b_comf), so assume it does.
            let a_i = if matches!(self.road.lane(c).kind, LaneKind::Drop | LaneKind::OnRamp) { a_self_new.min(-f.driver[i].b_comf) } else { a_self_new };
            a_newf_new = a_newf_new.min(self.follower_after_reaction(i, j, d - len, a_i, c));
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

    /// Acceleration the new follower `j` needs once it reacts to `i` moving in `gap` m ahead of it on lane
    /// `c` (`-INFINITY` if they touch first). A human follower answers a cut-in only after its brake
    /// reaction time (`react`: it keeps its present acceleration meanwhile), but MOBIL's safety test
    /// assumes an instant answer (Kesting, Treiber, Helbing 2007). So the test is also applied to the
    /// state after the follower's median expected-event reaction time (`DriverTable::reaction_expected`,
    /// Green 2000), with `i` at its new-lane acceleration `a_i` (human driver model with reaction time:
    /// Treiber, Kesting, Helbing 2006).
    fn follower_after_reaction(&self, i: usize, j: usize, gap: f32, a_i: f32, c: LaneId) -> f32 {
        let f = &self.fleet;
        let t = &self.prm.drivers;
        let rt = t.reaction_expected * if t.reaction_ref > 0.0 { f.driver[j].reaction / t.reaction_ref } else { 1.0 };
        let run = |v: f32, a: f32| if v + a * rt < 0.0 { (v * v / (2.0 * -a), 0.0) } else { (v * rt + 0.5 * a * rt * rt, v + a * rt) };
        let (ds_i, v_i) = run(f.v[i], a_i);
        let (ds_j, v_j) = run(f.v[j], f.a[j]);
        let g = gap + ds_i - ds_j;
        if g <= 0.0 {
            return -f32::INFINITY;
        }
        let ej = Ego { v: v_j, v0: self.v0(j, c), ..self.ego(j) };
        let me_later = Neighbor { gap: g, v: v_i, a: a_i, ..self.nb(i, g) };
        self.follow(j, &ej, Some(&me_later), None)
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
        // Passing room: what is left of the marked passing zone at `s` (`Road::passing_zones`, MUTCD 3B.02),
        // continued onto the next two-lane lanes only while the zone runs on across the lane end.
        let mut sight = ln.length - s;
        let mut zone_left = self.zone_left(lane, s);
        let mut zone_open = zone_left >= ln.length - s - 1e-3 && zone_left > 0.0;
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
            if zone_open {
                let z = self.zone_left(l, 0.0);
                zone_left += z;
                zone_open = z >= nl.length - 1e-3;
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

    /// Metres of marked passing zone left ahead of (lane, s) in the travel direction, 0 in a no-passing
    /// stretch. `Road::passing_zones` are in eastbound (`Through`) coordinates; on the oncoming lane the
    /// travel direction runs toward smaller eastbound s (see `Road::passing_at`).
    fn zone_left(&self, lane: LaneId, s: f32) -> f32 {
        if !self.road.passing_at(lane, s) {
            return 0.0;
        }
        let ln = self.road.lane(lane);
        let onc = ln.kind == LaneKind::Oncoming;
        let s0 = if onc { ln.oncoming_offset - s } else { s };
        let mut best = 0.0f32;
        for &(a, b) in &self.road.passing_zones {
            if s0 >= a && s0 <= b {
                best = best.max(if onc { s0 - a } else { b - s0 });
            }
        }
        best.min(ln.length - s)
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
                self.tail_from[i] = NONE;
                self.lc_rear_gap[i] = self.pend_rear_gap[i];
                self.merged[i] = self.pend_merged[i];
                self.pend_merged[i] = false;
                self.fleet.lane[i] = to;
                self.fleet.s[i] = self.scratch_s[i] + ds;
                self.fleet.since_lc[i] = 0.0;
                self.permit[i] = false;
                self.roll_permit[i] = false;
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
        self.tail_from[i] = from;
        self.fleet.lane[i] = to;
        self.permit[i] = false;
        self.roll_permit[i] = false;
        self.sneak[i] = self.sneak_go[i] && fl.kind == LaneKind::Approach && tl.kind == LaneKind::Connector;
        self.sneak_go[i] = false;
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
                let lb = self.road.lane(pb.lane);
                // Two connectors of one zone: crossing paths. Headings are not stored, so the closing
                // speed is taken at a right angle (the four-way box's crossings are perpendicular).
                let crossing = pa.lane != pb.lane && la.kind == LaneKind::Connector && lb.kind == LaneKind::Connector && la.zone == lb.zone;
                let closing_v = if head_on {
                    pa.v + pb.v
                } else if crossing {
                    (pa.v * pa.v + pb.v * pb.v).sqrt()
                } else {
                    (pa.v - pb.v).abs()
                };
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
            // Vehicles near this lane's end against the first vehicle on each successor lane: contact only where
            // that vehicle's body reaches back onto this lane, i.e. it came from here (`tail_from`). Its body
            // behind the successor's start lies on the lane it came from, so a vehicle that joined from another
            // lane (an entrant at a merge, a truck from a roundabout entry) is never projected back along this
            // one; when the two meet at the merge point, the follower's front crosses onto the successor and the
            // same-lane check above sees it. A vehicle with no recorded entry lane (spawned or changed lanes onto
            // the successor) is taken to reach back along the lane this vehicle is bound for.
            let ln = self.road.lanes[l];
            let ll = ln.length;
            for k in (st..en).rev() {
                let b = self.index.order[k] as usize;
                if self.fleet.s[b] < ll - TAIL_REACH {
                    break;
                }
                if self.opp[b] {
                    continue;
                }
                let bound = self.intended(b);
                for x in std::iter::once(ln.next).chain(ln.next_alt) {
                    if x == NONE {
                        continue;
                    }
                    let (ns, ne) = (self.index.start[x as usize] as usize, self.index.start[x as usize + 1] as usize);
                    let Some(j) = (ns..ne).map(|q| self.index.order[q] as usize).find(|&j| !self.opp[j]) else { continue };
                    let tail = if self.tail_from[j] != NONE { self.tail_from[j] } else if x == bound { l as LaneId } else { NONE };
                    if j != b && tail == l as LaneId && self.fleet.s[b] > ll + self.fleet.s[j] - self.fleet.length[j] {
                        self.crash(j, b);
                    }
                }
            }
        }
        // Crossing junction paths: two conflicting connectors of a zone whose bodies both cover their
        // crossing point (`ConflictZone::cross_s`) in the same step. This is how a failed yield ends.
        for z in 0..self.road.zones.len() {
            let n = self.road.zones[z].n as usize;
            for k in 0..n {
                for m in (k + 1)..n {
                    let zone = &self.road.zones[z];
                    let (ck, cm) = (zone.connectors[k], zone.connectors[m]);
                    if ck == NONE || cm == NONE || ck == cm || (zone.conflicts[k] >> m) & 1 == 0 {
                        continue;
                    }
                    let (xk, xm) = (zone.cross_s[k][m], zone.cross_s[m][k]);
                    let (sk, ek) = (self.index.start[ck as usize] as usize, self.index.start[ck as usize + 1] as usize);
                    let (sm, em) = (self.index.start[cm as usize] as usize, self.index.start[cm as usize + 1] as usize);
                    for p in sk..ek {
                        let a = self.index.order[p] as usize;
                        if self.opp[a] || self.fleet.s[a] < xk || self.fleet.s[a] - self.fleet.length[a] > xk {
                            continue;
                        }
                        for q in sm..em {
                            let b = self.index.order[q] as usize;
                            if a != b && !self.opp[b] && self.fleet.s[b] >= xm && self.fleet.s[b] - self.fleet.length[b] <= xm {
                                self.crash(a, b);
                            }
                        }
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

    /// Four-way box: N through (connector index 1) and E through (index 4) cross.
    fn crossing_pair(w: &World) -> (LaneId, f32, LaneId, f32) {
        let z = &w.road.zones[0];
        assert_eq!((z.conflicts[1] >> 4) & 1, 1, "N and E through cross");
        (z.connectors[1], z.cross_s[1][4], z.connectors[4], z.cross_s[4][1])
    }

    #[test]
    fn crossing_paths_in_a_junction_crash() {
        let mut w = world(road::four_way(ZoneControl::Priority, 150.0, 15.0), 8);
        let (ck, xk, cm, xm) = crossing_pair(&w);
        // A sits across the crossing; B arrives on the crossing path.
        let a = w.spawn(ck, xk + 1.0, 0.0, VehClass::Car).unwrap();
        let b = w.spawn(cm, xm - 6.0, 8.0, VehClass::Car).unwrap();
        let mut hit = None;
        for _ in 0..20 {
            w.step();
            if let Some(e) = w.events.iter().find(|e| matches!(e, Event::Crash { .. })) {
                hit = Some(*e);
                break;
            }
        }
        match hit {
            Some(Event::Crash { a: x, b: y }) => assert!((x, y) == (a, b) || (x, y) == (b, a)),
            other => panic!("no crossing contact: {other:?}"),
        }
        // Paths that do not reach the crossing at the same time: no contact.
        let mut w = world(road::four_way(ZoneControl::Priority, 150.0, 15.0), 8);
        let (ck, xk, cm, xm) = crossing_pair(&w);
        w.spawn(ck, xk + 6.0, 0.0, VehClass::Car).unwrap();
        w.spawn(cm, xm - 2.0, 0.0, VehClass::Car).unwrap();
        w.step();
        assert_eq!(crashes(&w), 0);
    }

    #[test]
    fn no_cut_in_the_follower_cannot_answer_within_its_reaction_time() {
        // Soak seed 2, t 132.2 s: lane 0 car braking behind a cut-in; lane 1 car 3.5 m behind its
        // projected rear, 2.4 m/s faster, accelerating. CAH says it could cope; after its reaction time it
        // cannot, so the change must not happen.
        let mut w = world(road::ring(2, 1000.0, 30.0), 8);
        let a = w.spawn(0, 100.0, 19.7, VehClass::Car).unwrap() as usize;
        let b = w.spawn(1, 91.7, 22.1, VehClass::Car).unwrap() as usize;
        w.fleet.a[b] = 1.13;
        w.fleet.since_lc[a] = 100.0;
        w.reindex();
        let ego = w.ego(a);
        assert_eq!(w.lc_eval(a, &ego, None, -2.2, 1, false), LcDecision::Stay);
        assert!(w.follower_after_reaction(a, b, 100.0 - 4.8 - 91.7, 1.0, 1) < -w.prm.mobil.b_safe);
        // Same pair 40 m apart: the follower copes.
        w.fleet.s[b] = 55.0;
        w.reindex();
        assert!(w.follower_after_reaction(a, b, 100.0 - 4.8 - 55.0, 1.0, 1) > -w.prm.mobil.b_safe);
        // Lane drop, seed 8 t 609.6 s: a car stopped at the drop end does not zipper in 5 m ahead of a
        // car rolling at 4.4 m/s and accelerating.
        let mut w = world(road::lane_drop(3, 2400.0, 29.0, 1000.0, 200.0), 8);
        let m = w.spawn(0, 973.9, 0.0, VehClass::Car).unwrap() as usize;
        let l = w.spawn(1, 963.95, 4.4, VehClass::Car).unwrap() as usize;
        w.fleet.a[l] = 1.38;
        for _ in 0..2 {
            w.reindex();
            w.scratch_lane[m] = NONE;
            w.steps += 1;
            w.merge_step(m, 0.0);
            assert_eq!(w.scratch_lane[m], NONE, "merged in front of a follower that cannot stop");
        }
    }

    #[test]
    fn box_blocker_counts_room_beyond_the_box_only() {
        let mut w = world(road::four_way(ZoneControl::Priority, 150.0, 15.0), 8);
        // E approach (1) -> E through connector (8 + 3 + 1 = 12) -> outbound of the W arm.
        let cn = w.road.lane(1).next;
        let out = w.road.lane(cn).next;
        let i = w.spawn(1, 140.0, 0.0, VehClass::Car).unwrap() as usize;
        // A stopped car 8 m past the box: 3.5 m of room behind it, less than a car plus its jam gap.
        let j = w.spawn(out, 8.0, 0.0, VehClass::Car).unwrap();
        assert_eq!(w.box_blocker(i, cn), Some(j));
        // Room enough beyond the box: no blocker.
        let mut w = world(road::four_way(ZoneControl::Priority, 150.0, 15.0), 8);
        let i = w.spawn(1, 140.0, 0.0, VehClass::Car).unwrap() as usize;
        w.spawn(out, 30.0, 0.0, VehClass::Car).unwrap();
        assert_eq!(w.box_blocker(i, cn), None);
    }

    #[test]
    fn vehicles_bound_for_one_merge_point_see_each_other() {
        // Roundabout arm 0: entry connector 12 and ring piece 3 both feed ring piece 0 (merge at its s = 0).
        let mut w = world(road::roundabout(18.0, 4, 150.0, 13.4), 8);
        let arc = w.road.lane(3).length;
        let e = w.spawn(12, 8.0, 5.0, VehClass::Car).unwrap();
        let c = w.spawn(3, arc - 14.0, 10.0, VehClass::Car).unwrap();
        w.reindex();
        let n = w.merge_leader(c as usize).expect("the circulating car follows the entrant across the merge");
        assert_eq!(n.id, e);
        assert!((n.gap - (14.0 - 2.0 - w.fleet.length[e as usize])).abs() < 1e-3, "gap {}", n.gap);
        assert!(w.merge_leader(e as usize).is_none(), "the entrant is ahead");
        let mut hit = 0;
        for _ in 0..200 {
            w.step();
            hit += crashes(&w);
        }
        assert_eq!(hit, 0, "merge contact");
        // Four-way exit merge: S right turn (14) and W through (18) both exit into the E outbound lane.
        let mut w = world(road::four_way(ZoneControl::Priority, 150.0, 15.0), 8);
        assert_eq!(w.road.lane(14).next, w.road.lane(18).next);
        let (l14, l18) = (w.road.lane(14).length, w.road.lane(18).length);
        let a = w.spawn(14, l14 - 1.0, 4.0, VehClass::Car).unwrap();
        let b = w.spawn(18, l18 - 6.0, 10.0, VehClass::Car).unwrap();
        w.reindex();
        let n = w.merge_leader(b as usize).expect("the through car follows the turner across the merge");
        assert_eq!(n.id, a);
        assert!((n.gap - (6.0 - 1.0 - w.fleet.length[a as usize])).abs() < 1e-3, "gap {}", n.gap);
        assert!(w.merge_leader(a as usize).is_none());
    }

    #[test]
    fn a_queue_moving_off_on_green_is_timed_by_its_acceleration() {
        // E/W green at t = 0. The E left turn (connector 13, slot 5) crosses the opposing W through (18).
        let mut w = world(road::four_way(ZoneControl::Signal, 150.0, 15.0), 8);
        let e = w.spawn(1, 140.0, 5.0, VehClass::Car).unwrap() as usize;
        w.fleet.route_next[e] = 13;
        let o = w.spawn(3, 145.0, 0.5, VehClass::Car).unwrap();
        w.reindex();
        let x = w.road.zones[0].cross_s[w.conn_idx[18] as usize][w.conn_idx[13] as usize];
        // Held at its line (or queued behind one that is): the constant-speed time, 0.5 m/s floor.
        w.held[o as usize] = true;
        let (t, who, _) = w.conflict_time(e, 0, w.conn_idx[13], true);
        assert_eq!(who, o);
        assert!((t - (5.0 + x) / 0.5).abs() < 0.05, "t {t}");
        // Free to go on green: at a_max it covers the 5 m to the line and the run to the crossing in seconds.
        let a = w.fleet.driver[o as usize].a_max;
        w.held[o as usize] = false;
        let (t, who, _) = w.conflict_time(e, 0, w.conn_idx[13], true);
        assert_eq!(who, o);
        let free = ((0.25 + 2.0 * a * (5.0 + x)).sqrt() - 0.5) / a;
        assert!((t - free).abs() < 0.05 && t < 10.0, "t {t} free {free}");
    }

    #[test]
    fn rolling_gap_is_kept_while_it_shrinks_and_dropped_when_it_closes() {
        // E left turn (connector 13) rolling at 3 m/s, 10 m before its line with a permit from a rolling gap.
        let setup = |o_s: f32| {
            let mut w = world(road::four_way(ZoneControl::Signal, 150.0, 15.0), 8);
            let e = w.spawn(1, 140.0, 3.0, VehClass::Car).unwrap() as usize;
            w.fleet.route_next[e] = 13;
            w.spawn(3, o_s, 13.0, VehClass::Car).unwrap();
            w.reindex();
            w.permit[e] = true;
            w.roll_permit[e] = true;
            (w, e)
        };
        // Opposing car 150 m out at 13 m/s: the gap is still usable, so the permit stays (no re-test
        // against the critical gap as the gap shrinks).
        let (mut w, e) = setup(0.0);
        assert!(w.stop_line(e).is_none());
        assert!(w.permit[e]);
        // Opposing car 10 m from its line at 13 m/s: it arrives before the turner can clear, and the
        // turner can still stop comfortably, so the gap is dropped and it holds.
        let (mut w, e) = setup(140.0);
        assert!(w.stop_line(e).is_some());
        assert!(!w.permit[e] && w.held[e]);
    }

    #[test]
    fn a_held_vehicle_has_no_green_priority() {
        let mut w = world(road::four_way(ZoneControl::Signal, 150.0, 15.0), 8);
        let e = w.spawn(1, 140.0, 3.0, VehClass::Car).unwrap() as usize;
        w.prio[e] = true;
        w.hold(e, 10.0);
        assert!(!w.prio[e]);
    }

    #[test]
    fn roundabout_entry_gap_counts_the_run_to_the_merge() {
        let mut w = world(road::roundabout(18.0, 4, 150.0, 13.4), 8);
        // Arm 0: approach 4, entry connector 12; zone 0 = [entry 12, ring piece 3].
        let e = w.spawn(4, 149.0, 0.0, VehClass::Car).unwrap() as usize;
        let c = w.spawn(3, 0.0, 10.0, VehClass::Car).unwrap();
        // From a stop, 1 m to the line plus the 10 m connector take about 3-4 s; a circulating car 5.5 s
        // away would then be 1.5-2.5 s (15-25 m) behind it at 10 m/s: harder than safe braking.
        assert!(!w.conflict_clear(e, 12, 0, 0, 1, c, 5.5, 1.0));
        assert!(w.conflict_clear(e, 12, 0, 0, 1, c, 15.0, 1.0));
        // Full run: entrant at the yield line, up to six circulating cars 6 s apart; no contact. The cars stay on
        // the ring (one lap is about 11 s), so a new one is placed only when the end of piece 1 behind the
        // spawn point is clear: `spawn` checks its own lane only, and a car dropped onto one arriving from
        // piece 1 is a test artifact, not a junction contact.
        let mut w = world(road::roundabout(18.0, 4, 150.0, 13.4), 64);
        w.spawn(4, 147.0, 0.0, VehClass::Car).unwrap();
        let arc = w.road.lane(1).length;
        let mut n = 0;
        for step in 0..1200 {
            let clear = (0..w.fleet.high).all(|j| !w.fleet.alive(j) || w.fleet.lane[j] != 1 || w.fleet.s[j] < arc - 25.0);
            if step % 60 == 0 && step < 360 && clear {
                let _ = w.spawn(2, 0.0, 9.0, VehClass::Car);
            }
            w.step();
            n += crashes(&w);
        }
        assert_eq!(n, 0, "entry crashes");
    }

    #[test]
    fn a_sneaker_yields_to_an_opposing_car_that_cannot_stop_on_yellow() {
        // Signal seed 3, t 837.4: at yellow onset an opposing truck 7 m out at 7.7 m/s lost its right to
        // enter in the gap scan (no permit, not green), the left turner waiting in the box went, and the truck,
        // unable to stop, entered into it. Arm 0 left = connector 10, arm 2 through = connector 15 (program 1,
        // yellow from t 65 to 69).
        let mut w = world(road::four_way(ZoneControl::Signal, 200.0, 15.0), 8);
        w.t = 66.0;
        let i = w.spawn(10, 6.0, 0.0, VehClass::Car).unwrap() as usize;
        w.sneak[i] = true;
        let j = w.spawn(2, 193.0, 7.7, VehClass::Car).unwrap();
        w.fleet.route_next[j as usize] = 15;
        w.reindex();
        let ci = w.conn_idx[10];
        assert_eq!(w.conflict_time(i, 0, ci, true).1, j, "cannot stop: it still has the right to enter");
        w.fleet.v[j as usize] = 1.0;
        assert_eq!(w.conflict_time(i, 0, ci, true).1, NONE, "can stop: it no longer has the right");
    }

    #[test]
    fn a_sneaker_stranded_after_its_phase_clears_and_cross_traffic_yields() {
        // Signal seed 3, t 3584.0: an arm 2 left turner still in the box when its phase (program 1) went
        // red was ignored as "waiting" by arm 3 on green and was hit. Program 1 is red from t 69 to 105.
        let mut w = world(road::four_way(ZoneControl::Signal, 200.0, 15.0), 8);
        w.t = 75.0;
        let s = w.spawn(16, 11.3, 0.0, VehClass::Car).unwrap() as usize;
        w.sneak[s] = true;
        w.tail_from[s] = 2;
        w.reindex();
        assert_eq!(w.own_aspect(s), Some(Aspect::Red));
        assert!(!w.sneak_waiting(s), "a turner whose phase is over is not just waiting");
        assert!(w.box_wait(s).is_none());
        assert!(w.permit[s], "it clears without a gap (UVC 11-202(a)1)");
        w.t = 45.0; // program 1 green: an ordinary sneaker waits for its gap
        w.permit[s] = false;
        assert!(w.sneak_waiting(s));
    }

    #[test]
    fn a_sneaker_waiting_for_a_gap_is_no_merge_leader_for_an_opposing_right_turn() {
        // Signal seed 4, t 320.6: an arm 2 right turner on green (exit shared with arm 0's left turn) took the
        // left turner waiting in the box as its merge leader and stopped at 9 m/s2; the car behind hit it.
        let mut w = world(road::four_way(ZoneControl::Signal, 200.0, 15.0), 8);
        w.t = 40.0; // program 1 (arms 0 and 2) green from t 35 to 65
        let s = w.spawn(10, 2.4, 0.0, VehClass::Car).unwrap() as usize;
        w.sneak[s] = true;
        w.tail_from[s] = 0;
        let i = w.spawn(2, 189.3, 2.4, VehClass::Car).unwrap() as usize;
        w.fleet.route_next[i] = 14;
        w.prio[i] = true;
        w.reindex();
        assert_eq!(w.road.lane(10).next, w.road.lane(14).next, "arm 0 left and arm 2 right share an exit");
        assert!(w.merge_leader(i).is_none_or(|n| n.id != s as VehId));
        w.permit[s] = true;
        assert_eq!(w.merge_leader(i).map(|n| n.id), Some(s as VehId), "once it has its gap it merges first");
    }

    #[test]
    fn a_car_entering_upstream_is_conflicting_flow_at_the_next_entry() {
        // Roundabout seed 3, t 3257.5: a truck at arm 1's yield line (approach 5, entry 13; zone 1 =
        // [entry 13, ring piece 0]) took a gap while a car on arm 0's entry connector 12 was 3 m from joining
        // ring piece 0, 31 m before arm 1's merge point. Ring 0's `feeder` is ring piece 3, so the car was
        // not seen; the truck pulled out in front of it and the car stopped hard on the ring.
        let mut w = world(road::roundabout(18.0, 4, 150.0, 13.4), 8);
        let e = w.spawn(5, 146.7, 0.0, VehClass::Truck).unwrap() as usize;
        let c = w.spawn(12, 7.3, 5.3, VehClass::Car).unwrap();
        w.reindex();
        let (t, who, _) = w.conflict_time(e, 1, 0, true);
        assert_eq!(who, c, "the car joining the ring upstream is the conflicting vehicle");
        assert!(t < 6.0, "it reaches the merge point in about 5 s, got {t}");
        let mut n = 0;
        for _ in 0..300 {
            w.step();
            n += crashes(&w);
        }
        assert_eq!(n, 0, "no contact on the ring");
    }

    #[test]
    fn player_crossing_contact_blames_the_failed_yield() {
        let mut w = world(road::four_way(ZoneControl::Priority, 150.0, 15.0), 8);
        let (ck, xk, cm, xm) = crossing_pair(&w);
        // The AI pulled out on the minor road without a gap (failed yield); the player has the major road.
        let ai = w.spawn(ck, xk + 1.0, 0.0, VehClass::Car).unwrap();
        w.failed_yield[ai as usize] = true;
        let pl = w.spawn_player(cm, xm - 3.0, 6.0).unwrap();
        w.had_priority[pl as usize] = true;
        for _ in 0..20 {
            w.drive_player(pl, 0.0, None, false);
            w.step();
            if w.faults.entries().len() > 0 {
                break;
            }
        }
        let (c, v) = w.faults.entries().first().copied().expect("contact logged");
        let (ai_party, ai_is_a) = if c.a.id == ai { (c.a, true) } else { (c.b, false) };
        assert!(ai_party.failed_yield);
        assert_eq!(v.rule, fault::FaultRule::FailedToYield);
        assert_eq!(v.at_fault, if ai_is_a { fault::AtFault::A } else { fault::AtFault::B });
        assert!(c.closing_v > 5.0, "closing {}", c.closing_v);
    }

    #[test]
    fn passes_start_only_inside_marked_zones() {
        // Passing zone 400..1500 m only; a slow truck ahead of a car from the start.
        let mut w = world(road::two_lane(4000.0, 25.0, &[(400.0, 1500.0)]), 8);
        assert_eq!(w.zone_left(0, 100.0), 0.0);
        assert!((w.zone_left(0, 1000.0) - 500.0).abs() < 1e-3);
        // Oncoming lane: eastbound 1000 is its s = 3000; travel runs toward eastbound 400.
        assert!((w.zone_left(1, 3000.0) - 600.0).abs() < 1e-3);
        let t = w.spawn(0, 60.0, 15.0, VehClass::Truck).unwrap();
        w.fleet.driver[t as usize].v0_factor = 0.6;
        let c = w.spawn(0, 20.0, 15.0, VehClass::Car).unwrap();
        let mut started = Vec::new();
        for _ in 0..1500 {
            let before = w.fleet.s[c as usize];
            w.step();
            for e in &w.events {
                if let Event::PassStart { id } = *e {
                    assert_eq!(id, c);
                    started.push(before);
                }
            }
        }
        assert!(!started.is_empty(), "the car passes the slow truck inside the zone ({c})");
        for s in &started {
            assert!(w.road.passing_at(0, *s), "pass started at {s} outside the zone");
        }
    }

    // ---- detector geometry: bodies placed by hand, then one overlap pass (no driving) -------------

    fn put_len(w: &mut World, lane: LaneId, s: f32, class: VehClass) -> usize {
        let (length, mass, power) = body(class);
        let sp = Spawn { lane, s, v: 0.0, class, length, mass, power, driver: DriverParams::default(), player: false };
        w.fleet.spawn(sp).unwrap() as usize
    }

    fn put(w: &mut World, lane: LaneId, s: f32) -> usize {
        put_len(w, lane, s, VehClass::Car)
    }

    /// Contacts the detector reports for the bodies as placed.
    fn contacts(w: &mut World) -> usize {
        w.events.clear();
        w.reindex();
        w.overlaps();
        crashes(w)
    }

    #[test]
    fn detector_same_lane() {
        for (gap, want) in [(0.5, 0), (-0.5, 1)] {
            let mut w = world(road::freeway(1, 500.0, 30.0), 4);
            put(&mut w, 0, 100.0);
            put(&mut w, 0, 100.0 + CAR_LENGTH + gap);
            assert_eq!(contacts(&mut w), want, "gap {gap}");
        }
    }

    /// Roundabout, 4 arms: entry 12 and ring piece 3 both feed ring piece 0 at its s = 0; ring 3 also
    /// exits into outbound 8 at the same point.
    fn rb() -> World {
        world(road::roundabout(18.0, 4, 150.0, 13.4), 8)
    }

    #[test]
    fn detector_across_a_lane_end() {
        // The car ahead came from the entry; the entry car behind it is at the connector's end.
        for (s_ahead, want) in [(3.0, 1), (CAR_LENGTH - 0.5, 1), (CAR_LENGTH + 0.5, 0)] {
            let mut w = rb();
            put(&mut w, 12, 10.0);
            let j = put(&mut w, 0, s_ahead);
            w.tail_from[j] = 12;
            assert_eq!(contacts(&mut w), want, "car ahead at {s_ahead}");
        }
        // The same along the ring, also for a follower that exits there (the tail is on its lane).
        let arc = rb().road.lane(3).length;
        for exits in [false, true] {
            for (s_back, want) in [(arc - 3.0, 0), (arc - 0.5, 1)] {
                let mut w = rb();
                let b = put(&mut w, 3, s_back);
                if exits {
                    w.fleet.route_next[b] = 8;
                }
                let j = put(&mut w, 0, 2.0);
                w.tail_from[j] = 3;
                assert_eq!(contacts(&mut w), want, "follower at {s_back}, exits {exits}");
            }
        }
        // A truck ahead reaches 21 m back along its own lane.
        let mut w = rb();
        put(&mut w, 3, arc - 17.0);
        let j = put_len(&mut w, 0, 0.3, VehClass::Truck);
        w.tail_from[j] = 3;
        assert_eq!(contacts(&mut w), 1, "car under the truck's trailer");
    }

    #[test]
    fn detector_merge_point() {
        let arc = rb().road.lane(3).length;
        // Harness crash log (roundabout, t=333.5): a truck that just entered ring 0 from the entry and a car
        // stopped 12.7 m into ring 3. The truck's body is on the entry, not on ring 3: no contact.
        for s_ring in [7.8, 12.7, arc - 0.5] {
            let mut w = rb();
            put(&mut w, 3, s_ring);
            let j = put_len(&mut w, 0, 0.3, VehClass::Truck);
            w.tail_from[j] = 12;
            assert_eq!(contacts(&mut w), 0, "entered truck, ring 3 car at {s_ring}");
        }
        // An exiting ring car never touches an entrant that joined ring 0 from the entry.
        let mut w = rb();
        let b = put(&mut w, 3, arc - 0.5);
        w.fleet.route_next[b] = 8;
        let j = put(&mut w, 0, 2.0);
        w.tail_from[j] = 12;
        assert_eq!(contacts(&mut w), 0, "exit vs entrant");
        // A circulating car that crosses the merge point while the entrant's tail still covers it.
        let mut w = rb();
        let b = put(&mut w, 0, 0.3);
        w.tail_from[b] = 3;
        let j = put(&mut w, 0, 2.0);
        w.tail_from[j] = 12;
        assert_eq!(contacts(&mut w), 1, "circulating car into the entrant's tail at the merge");
        // A vehicle with no recorded entry lane reaches back along the lane the follower is bound for.
        let mut w = rb();
        put(&mut w, 3, arc - 0.5);
        put(&mut w, 0, 2.0);
        assert_eq!(contacts(&mut w), 1, "unknown tail");
        // Entry car at or short of the line and circulating cars on ring 3 short of the merge: apart.
        for s_ring in [0.0, 8.0, 12.0, 17.0, arc - CAR_LENGTH - 0.5] {
            for s_entry in [6.0, 10.0] {
                let mut w = rb();
                put(&mut w, 12, s_entry);
                put(&mut w, 3, s_ring);
                assert_eq!(contacts(&mut w), 0, "entry car at {s_entry}, ring 3 car at {s_ring}");
            }
        }
    }

    #[test]
    fn detector_crossing_point() {
        let fw = || world(road::four_way(ZoneControl::Priority, 150.0, 15.0), 8);
        let (ck, xk, cm, xm) = crossing_pair(&fw());
        for (sa, sb, want) in [
            (xk + 1.0, xm + 1.0, 1),
            (xk + CAR_LENGTH - 0.5, xm + CAR_LENGTH - 0.5, 1),
            (xk - 0.5, xm + 1.0, 0),
            (xk + CAR_LENGTH + 0.5, xm + 1.0, 0),
            (xk + 1.0, xm - 0.5, 0),
        ] {
            let mut w = fw();
            put(&mut w, ck, sa);
            put(&mut w, cm, sb);
            assert_eq!(contacts(&mut w), want, "at {sa} / {sb}");
        }
    }

    /// Harness crash log (two-way stop, t=2541.8): a minor N through car took a 4.4 s gap to an E approach
    /// car crossing its path 3.5 m in, and was hit 10.5 m in by a W through car arriving 0.1 s later.
    #[test]
    fn a_minor_through_gap_is_checked_against_each_stream_at_its_crossing() {
        // Permit for N through (connector 9, slot 1) with E through (12, slot 4) and W through (18, slot 10)
        // cars arriving at their crossings `margin_near` / `margin_far` s after N could clear each one.
        let permit = |margin_near: f32, margin_far: f32| -> (bool, f32, f32, String) {
            let mut w = world(road::four_way(ZoneControl::Priority, 150.0, 15.0), 8);
            let z = w.road.zones[0];
            let (a_max, dist) = (0.6f32, 1.9f32);
            let arm = w.road.lane(0).length;
            let i = w.spawn(0, arm - dist, 0.0, VehClass::Car).unwrap() as usize;
            let d = &mut w.fleet.driver[i];
            (d.a_max, d.gap_mult, d.v0_factor) = (a_max, 0.3, 1.0);
            // Time for N to get its rear past a crossing `x` m into its connector on the run `conflict_clear` uses.
            let clear = |w: &World, x: f32| {
                let mut ego = Ego { v0: w.v0(i, 9), ..w.ego(i) };
                let (mut d, mut t, dt) = (0.0f32, 0.0f32, w.cfg.dt);
                while d < dist + x + CAR_LENGTH {
                    let vn = (ego.v + w.follow(i, &ego, None, None) * dt).max(0.0);
                    d += 0.5 * (ego.v + vn) * dt;
                    ego.v = vn;
                    t += dt;
                }
                t
            };
            let (t_e, t_w) = (clear(&w, z.cross_s[1][4]) + margin_near, clear(&w, z.cross_s[1][10]) + margin_far);
            for (lane, k, t) in [(1 as LaneId, 4usize, t_e), (3, 10, t_w)] {
                if !t.is_finite() {
                    continue;
                }
                let v = 8.0;
                let j = w.spawn(lane, arm - (v * t - z.cross_s[k][1]), v, VehClass::Car).unwrap() as usize;
                w.fleet.driver[j].v0_factor = v / w.road.lane(lane).speed_limit; // cruising: arrives at v
            }
            w.reindex();
            w.stopped[i] = true;
            w.gap_entry(i, Entry::Stop, dist, 9, Movement::MinorThrough);
            let why = [4usize, 10]
                .map(|k| {
                    let (t, j, _) = w.conflict_time_in(i, 0, 1, true, k);
                    let c = j != NONE && w.conflict_clear(i, 9, 0, 1, k, j, t, dist);
                    format!("slot {k}: t {t:.2} clear {c}")
                })
                .join(", ");
            (w.permit[i], t_e, t_w, why)
        };
        let (ok, t_e, t_w, why) = permit(0.6, -0.6);
        assert!(t_e < t_w, "the near stream's car is the first to arrive ({t_e} / {t_w})");
        assert!(!ok, "the far stream's car arrives before N clears its crossing ({t_e} / {t_w}): {why}");
        let (ok, t_e, _, why) = permit(0.6, f32::INFINITY);
        assert!(ok, "the near stream cleared in time ({t_e}): {why}");
    }

}
