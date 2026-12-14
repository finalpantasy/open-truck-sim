//! Traffic on the lane graph.
//!
//! A fixed pool of vehicles. Each one drives its lane in the stock way
//! (`A:/dev/wts-re/specs/traffic.md` 5 and 6): a per-driver safety and
//! patience, the lane's speed band ([`crate::speed::lane_speed`]), speed
//! requests for bends, lights, `stop` rules and lane ends, the stock following
//! rule for vehicles and the player ahead ([`crate::follow`]), and the stock
//! mover with its jerk limits. It picks a continuation at random where the
//! lane splits, and is taken out when it is far from the player or its lane
//! ends. There are no lane changes, no overtaking, no right of way at
//! unsignalled junctions and no reaction to being hit.
//!
//! [`Sim::step`] allocates nothing: every buffer is sized in [`Sim::new`].
//!
//! Ours, not stock (see `docs/traffic.md`): the spawn and despawn distances
//! and the vehicle count; a hard stop within 0.2 m of an obstacle (a guard
//! the stock mover does not have); lanes without speed-limit data keep the
//! last limit seen. Read from the game's files: the lane speed limits, each
//! vehicle's mover fields, the signal programs, and the `stop` rule's two
//! parameters in `def/world/traffic_rules.sii`.

use std::sync::Arc;

use wts_nav::query::LanePoint;
use wts_nav::{Graph, NONE, eflag, kind, link};

use crate::character::{Character, unit};
use crate::conflict::{ConflictMap, Rider, motion_of, wait_room};
use crate::follow::{Lead, follow};
use crate::density::{Density, count_limit, global_limit, speed_factor};
use crate::limits::Limits;
use crate::params::TypeDefaults;
use crate::signals::SignalSet;
use crate::speed::{Drive, Env, LaneLimits, Mover, Plan, curve_speed, grip, lane_speed};
use crate::zones::Zones;

/// Size of the vehicle pool: stock max_vehicle_count 50 x g_traffic, with room
/// for g_traffic up to 1.28 (part A 3.5; the global limit is the cap, not the pool).
pub const MAX_VEHICLES: usize = 64;
/// Planned edges kept ahead of each vehicle.
const PATH: usize = 8;
/// The route-list look-ahead where the record search starts, metres. Declared divergence from 27.15 item 1 (100 m + 3 x v0): fixed at the
/// value for v0 = 20 m/s, not scaled by the vehicle's speed.
const RECORD_LOOKAHEAD: f32 = 160.0;
/// Added to the look-ahead while the vehicle's lane has its urban bit clear (27.1 line 726, 27.15 item 5), metres.
const RECORD_RURAL_EXTRA: f32 = 500.0;
/// Points of the lane ahead looked at per vehicle and step.
const AHEAD_POINTS: usize = 40;
const CANDIDATES: usize = 8192;
/// Pad around an item whose map record stores no box (all zero): the stock point bound, 10.125 m (spec 27.49 item 1). Items with
/// a stored box use it as it is (`wts_nav::ItemInfo::horizontal_bound`).
const EMPTY_BOX_PAD: f64 = 10.125;

/// Braking the spawn speed is chosen for (ours: the spawn rules are not stock yet), m/s2.
const SPAWN_BRAKE: f32 = 2.5;
/// Front bumper to a red signal's stop point before the driver's own
/// `ai_stop_distance`: the profile's `stop_distance`, 0.5 m in every stock
/// profile (spec 11).
const STOP_MARGIN: f32 = 0.5;
/// Spawn candidates: lanes starting within this of the player, meters (the forward remove distance and a margin).
const REACH: f64 = crate::params::REMOVE_DISTANCE_FORWARD as f64 + 150.0;
/// Reach of the second source (traffic-complete 2.2 item 5g): 800 m + 30 s x 50 km/h = 1216.7 m, plus the lane.
const SECOND_REACH: f64 = 1250.0;
/// Marks a second-source point in `rule_points` (the candidate index in the low bits).
const SECOND: u32 = 1 << 31;
/// Marks a prefab point in `rule_points`: `PREFAB | point index << 1 | second-source bit`.
const PREFAB: u32 = 1 << 30;
/// The virtual vehicle of the second source drives at 50 km/h (spec 2.2 item 5g).
const SECOND_SPEED: f32 = 13.888889;
/// 2.3 item 2 (27.59): a road lane needs more than this many meters past its point.
const LANE_PAST_POINT_MIN: f32 = 15.0;
/// The zones' update cycle, seconds (spec A 0).
const ZONE_CYCLE: f32 = 0.1;
/// The traffic density setting `g_traffic` (stock default 1).
const G_TRAFFIC: f32 = 1.0;
/// Room kept between a vehicle's side and the player's vehicle, meters: used by
/// both the swept oriented-box test and the long-range lane-entry check.
const SIDE_ROOM: f32 = 0.05;
/// Half the distance between the two points of its path a body is laid through, meters.
const AXLE: f32 = 1.4;

/// 27.94 item 3: the spawn seed (path pose at the spawn distance, shifted to the front axle) is read, so the first tick draws the steer like any other.
const STEER_SEED_READ: bool = true;
/// The body is checked against the player's this far ahead along its lane, meters.
const SWEEP: f32 = 35.0;
/// Step along the vehicle's lane for the swept oriented-box check, meters.
const SWEEP_STEP: f32 = 0.5;
/// Obstacle code of pool slot 0; slot `j` is `CAR + j`. Lower codes: 2 signal, 3 stop rule, 4 lane end, 5 player.
const CAR: u8 = 100;
/// The player counts as parked after standing this long, seconds (contact checks).
const PARKED: f32 = 2.0;
/// A vehicle that has not moved for this long is taken out, seconds.
const STUCK: f32 = 150.0;

static BIRTH_TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Result of one spawn attempt (6.5): created, a plain failure, or the retry class (no free space, too far).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spawn {
    Created,
    Fail,
    Retry,
}

/// What the pool slot's model is, as far as driving goes.
#[derive(Clone, Copy, Debug)]
pub struct Kind {
    /// Origin to front bumper and to rear bumper, meters.
    pub front: f32,
    pub back: f32,
    /// Half the body width, meters.
    pub half_width: f32,
    pub truck: bool,
    /// `max_speed` of the vehicle's definition, m/s.
    pub max_speed: f32,
    /// `engine_power`, `vehicle_mass` (plus trailers) and `deceleration_limit`.
    pub drive: Drive,
    /// `safe_distance`: room followers keep behind it, meters.
    pub safe_distance: f32,
    /// It pulls trailers (patience +0.2, bend grip x0.4).
    pub trailer: bool,
    /// `displacement_limit` (spec 18.14.2): -1 leaves the lateral offset free, 0 turns it off, above 0 clamps it.
    pub displacement_limit: f32,
    /// Front axle ahead of the origin (m) and the steer drag length L (27.84w item 1); L = 0 draws no steer.
    pub front_axle: f32,
    pub drag_len: f32,
}

impl Kind {
    /// A car or truck of this size with its type's stock mover defaults.
    pub fn sized(front: f32, back: f32, half_width: f32, truck: bool) -> Kind {
        let d = if truck { TypeDefaults::TRUCK } else { TypeDefaults::OTHER };
        Kind { front, back, half_width, truck, max_speed: d.max_speed, drive: Drive { engine_power: d.engine_power, mass: d.mass, deceleration_limit: d.deceleration_limit }, safe_distance: d.safe_distance, trailer: false, displacement_limit: -1.0, front_axle: 0.0, drag_len: 0.0 }
    }

    /// The mover fields of a vehicle definition. `trailer` stays as it is: it
    /// holds only when the caller spawns the trailer chain (and adds its mass).
    pub fn with_def(self, def: &crate::vehicles::VehicleDef) -> Kind {
        Kind { max_speed: def.max_speed_kph / 3.6, drive: Drive { engine_power: def.engine_power, mass: def.mass, deceleration_limit: def.deceleration_limit }, safe_distance: def.safe_distance, displacement_limit: def.displacement_limit, ..self }
    }
}

/// The player's vehicle, as traffic sees it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Player {
    /// The tractor's origin (spawn and despawn distances are taken from it).
    pub position: [f64; 3],
    pub speed: f32,
    /// The tractor first, then the trailer if there is one (coupled or left standing).
    pub parts: [Part; 2],
    pub count: u8,
}

/// One rigid body of the player's vehicle as a rectangle on the ground.
#[derive(Clone, Copy, Debug, Default)]
pub struct Part {
    pub position: [f64; 3],
    /// Unit vector, horizontal.
    pub forward: [f32; 2],
    /// Origin to the front end and to the rear end, meters.
    pub front: f32,
    pub back: f32,
    pub half_width: f32,
}

impl Part {
    /// Distance along the centre line `pts` at which it enters this rectangle
    /// widened by `widen` on both sides: where a body that wide following the
    /// line first touches. `None` if the line stays clear.
    fn enters(&self, widen: f32, pts: &[LanePoint]) -> Option<f32> {
        let f = self.forward;
        let half = self.half_width + widen;
        let local = |p: &LanePoint| {
            let d = [(p.position[0] - self.position[0]) as f32, (p.position[2] - self.position[2]) as f32];
            [d[0] * f[0] + d[1] * f[1], d[1] * f[0] - d[0] * f[1]]
        };
        for w in pts.windows(2) {
            // Not a road on another level (a bridge over the player).
            if (w[0].position[1] - self.position[1]).abs() > 4.0 {
                continue;
            }
            let (a, b) = (local(&w[0]), local(&w[1]));
            let (mut t0, mut t1) = (0.0f32, 1.0f32);
            let mut hit = true;
            for (k, (lo, hi)) in [(-self.back, self.front), (-half, half)].into_iter().enumerate() {
                let d = b[k] - a[k];
                if d.abs() < 1e-6 {
                    hit &= a[k] >= lo && a[k] <= hi;
                } else {
                    let (x, y) = ((lo - a[k]) / d, (hi - a[k]) / d);
                    t0 = t0.max(x.min(y));
                    t1 = t1.min(x.max(y));
                }
            }
            if hit && t0 <= t1 {
                return Some(w[0].distance + t0 * (w[1].distance - w[0].distance));
            }
        }
        None
    }

    /// Whether this rectangle and another one overlap (separating axes).
    fn overlaps(&self, other: &Part) -> bool {
        let corners = |p: &Part| {
            let (f, r) = (p.forward, [-p.forward[1], p.forward[0]]);
            [(p.front, p.half_width), (p.front, -p.half_width), (-p.back, p.half_width), (-p.back, -p.half_width)].map(|(u, v)| [(p.position[0] - self.position[0]) as f32 + f[0] * u + r[0] * v, (p.position[2] - self.position[2]) as f32 + f[1] * u + r[1] * v])
        };
        let (a, b) = (corners(self), corners(other));
        for axis in [self.forward, [-self.forward[1], self.forward[0]], other.forward, [-other.forward[1], other.forward[0]]] {
            let span = |c: &[[f32; 2]; 4]| c.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), p| {
                let d = p[0] * axis[0] + p[1] * axis[1];
                (lo.min(d), hi.max(d))
            });
            let ((a0, a1), (b0, b1)) = (span(&a), span(&b));
            if a1 < b0 || b1 < a0 {
                return false;
            }
        }
        (self.position[1] - other.position[1]).abs() < 4.0
    }
}

/// Where a pool slot's vehicle is.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pose {
    pub alive: bool,
    /// What the vehicle waited for at its last step: the obstacle kind (5 the player, 100 + slot another vehicle, below that a rule or signal) and the gap to it, meters.
    pub lead_kind: u8,
    pub lead_gap: f32,
    pub position: [f64; 3],
    /// Unit vector of travel.
    pub forward: [f32; 3],
    /// Meters driven since it appeared (wheel spin).
    pub travelled: f32,
    pub speed: f32,
    /// Standing or slowing for a red or yellow signal.
    pub held: bool,
    /// Standing before a junction slot, waiting for another vehicle (right of way).
    pub row_hold: bool,
    /// Standing behind the player's vehicle.
    pub queued: bool,
    /// The lane it is on and the distance along it.
    pub edge: u32,
    pub s: f32,
    /// The driver's safety draw `s` (traffic.md 5.1), fixed at creation: the AI head-lamp number `f` (render-frame.md RA5-AI-F).
    pub safety: f32,
    /// The vehicle steer of the frontmost wheel pair, radians (27.93 item 4; forward only, 0 while the vehicle has no drag length).
    pub steer: f32,
}

#[derive(Clone, Copy)]
struct Car {
    /// The posted-rule latch R (traffic-complete 27.80), m/s; none until a rule is found behind the spawn place or passed.
    posted: Option<f32>,
    alive: bool,
    /// Seconds since creation (the 0.5 s collision test of traffic-complete 9.3).
    age: f32,
    /// Kill flag (traffic-complete 10.2 step 1): removed at its next visit, at any distance.
    kill: bool,
    /// Seconds since a draw callback last saw it (traffic-complete 10.2 step 4); starts at 1000 like a stock model.
    unseen: f32,
    edge: u32,
    s: f32,
    speed: f32,
    path: [u32; PATH],
    path_len: u8,
    /// The lane ends after the planned path.
    dead_end: bool,
    /// The route object's random seed (traffic-complete 6.11), the sibling lane a forced change aims for, and the lane that was checked for it.
    route_seed: u32,
    route_sib: u32,
    sib_for: u32,
    /// The route-next record asks for a change at once (27.3 forced byte); otherwise the direction function moves toward it.
    route_forced: bool,
    /// Diagnostic: which rule started the pending lane change (`lane_change::WHY_*`), printed by the lane-change trace.
    lc_why: u8,
    rng: u32,
    /// Speed-limit inputs of the last lane that had them, and the lane they were looked up on.
    lanes: LaneLimits,
    lanes_edge: u32,
    /// Safety and patience.
    ch: Character,
    /// The mover's stored acceleration, m/s2.
    a: f32,
    /// Last lane speed `ls`, m/s.
    limit: f32,
    travelled: f32,
    /// The previous tracked point and body heading of the steer (steer.rs); none until its first tick.
    steer_state: Option<crate::steer::Steer>,
    steer: f32,
    /// Seconds standing at the `stop` rule ahead; the edge whose rule was served.
    stop_wait: f32,
    stop_served: u32,
    /// Seconds held by the right-of-way rule at a junction slot, and the calm mark of this vehicle (once per vehicle).
    row_wait: f32,
    /// Seconds standing with the junction hold as the nearest obstacle (red, queue and player holds do not count).
    row_only: f32,
    /// What the nearest obstacle was at the last step (the `consider` kind) and its gap.
    lead: (u8, f32),
    row_marked: bool,
    /// The density rule's vehicle-type number (`Sim::rule_types`), u16::MAX for none; the mix vehicle, u32::MAX for none.
    vtype: u16,
    pick: u32,
    still: f32,
    held: bool,
    queued: bool,
    /// The lane it came from (`NONE` right after it appeared).
    prev_edge: u32,
    position: [f64; 3],
    forward: [f32; 3],
    /// Random lateral offset (spec 14): the applied offset, its target and the seconds to the next target move, meters
    /// right of travel (18.14.2).
    lat: f32,
    lat_target: f32,
    lat_timer: f32,
    /// Lane change (lane_wire.rs): the route task, the child task, and the lateral blend (offset now, at the start, length and distance left).
    lc_task: Option<crate::lane_change::RouteTask>,
    lc_child: Option<crate::lane_change::ChangeTask>,
    lc_off: f32,
    lc_off0: f32,
    lc_len: f32,
    lc_left: f32,
    /// Held-up timer (12.2, 27.5), this step's held-up mark (bit 30, the f = 0 case of 18.14.1),
    /// the overtake task (type 3) and the slot of the vehicle it passes.
    /// Held-up timer (27.11): T0 = 1 + 3p seconds at spawn.
    held_t: f32,
    /// Time since the last 0.1 s manager cycle of the held-up timer.
    held_clock: f32,
    held_mark: bool,
    ot: Option<crate::lane_change::Overtake>,
    ot_lead: u32,
}

/// What the right-of-way query needs of vehicle `j`.
/// Priority class of a vehicle (traffic.md 10, 18.4): 3 once it is 0.5 m past a traffic light (its lane names a signal),
/// held for the 50 m release range; otherwise 0. No stock Barstow curve carries a major_road or minor_road rule [data: the
/// `conflicts` command lists every rule token], so classes 1 and 2 are not set here.
fn class_word(g: &Graph, c: &Car) -> u32 {
    let lit = |e: u32, s: f32| e != NONE && g.edges.get(e as usize).is_some_and(|ed| ed.kind == kind::PREFAB && ed.semaphore >= 0) && s > 0.5;
    if lit(c.edge, c.s) || (c.prev_edge != NONE && c.s < 50.0 && lit(c.prev_edge, 1.0e9)) { 3 << 16 } else { 0 }
}

fn rider<'a>(g: &Graph, kinds: &[Kind], j: usize, c: &'a Car) -> Rider<'a> {
    let k = &kinds[j];
    Rider { edge: c.edge, s: c.s, prev: c.prev_edge, path: &c.path[..c.path_len as usize], speed: c.speed, front: k.front, back: k.back, prio: class_word(g, c), kind: 1, motion: motion_of(c.speed, c.limit, k.drive.engine_power, k.drive.mass, c.ch.s, k.drive.deceleration_limit), id: j }
}

/// A vehicle that has not yet met speed-limit data: 50 km/h posted (ours).
const NO_LIMITS: LaneLimits = LaneLimits { posted_default: 13.9, cap_default: f32::INFINITY, posted_own: 13.9, cap_own: f32::INFINITY, urban: false, k: 1, n: 1, no_speed_class: false };
/// Seconds a vehicle has stood with the junction hold as the nearest obstacle (kind 6). A vehicle standing at a red light, a stop line,
/// a dead end, the player or a leader does not count even when a junction slot lies ahead of it too.
fn junction_hold_time(prev: f32, row: bool, nearest_kind: u8, speed: f32, dt: f32) -> f32 {
    if row && nearest_kind == 6 && speed < 0.5 { prev + dt } else { 0.0 }
}

#[path = "birth_danger.rs"]
mod birth_danger;
#[path = "lane_wire.rs"]
pub mod lane_wire;
#[path = "posted.rs"]
pub mod posted;

const NO_CAR: Car = Car { alive: false, posted: None, age: 0.0, kill: false, unseen: crate::removal::UNSEEN_START, edge: NONE, s: 0.0, speed: 0.0, lanes: NO_LIMITS, lanes_edge: NONE, ch: Character { s: 0.65, p: 0.5 }, a: 0.0, path: [NONE; PATH], path_len: 0, dead_end: false, route_seed: 1, route_sib: NONE, sib_for: NONE, route_forced: false, lc_why: 0, rng: 1, limit: 13.9, travelled: 0.0, steer_state: None, steer: 0.0, stop_wait: 0.0, stop_served: NONE, row_wait: 0.0, row_only: 0.0, lead: (0, f32::INFINITY), row_marked: false, still: 0.0, held: false, queued: false, prev_edge: NONE, position: [0.0; 3], forward: [0.0, 0.0, -1.0], lat: 0.0, lat_target: 0.0, lat_timer: 0.0, lc_task: None, lc_child: None, lc_off: 0.0, lc_off0: 0.0, lc_len: 1.0, lc_left: 0.0, held_t: 2.5, held_clock: 0.0, held_mark: false, ot: None, ot_lead: NONE, vtype: u16::MAX, pick: u32::MAX };

/// Counters of a run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub steps: u64,
    pub spawned: u64,
    pub despawned_far: u64,
    pub despawned_end: u64,
    pub despawned_stuck: u64,
    /// Removed by the kill flag of a collision younger than 0.5 s (traffic-complete 9.3 step 2).
    pub despawned_young_crash: u64,
    pub alive: u32,
    /// Sum of the live count over steps taken at sim time 20 s or later, and the lives ended (age at removal) at that time: mean live and mean life.
    pub live_sum: u64,
    pub live_steps: u64,
    pub life_sum: f64,
    pub life_n: u64,
    pub peak_alive: u32,
    /// The start fill (traffic-complete 10.5, 27.44): placements tried and vehicles placed.
    pub fill_attempts: u32,
    pub fill_placed: u32,
    /// Vehicles standing at a red or yellow signal right now, and the most at once.
    pub at_red: u32,
    pub peak_at_red: u32,
    /// Vehicles held before a junction slot by the right-of-way arbitration right now, the most at once, and vehicle-steps held.
    pub row_holding: u32,
    pub peak_row_holding: u32,
    pub row_hold_steps: u64,
    /// Longest a vehicle stood at a slot hold, seconds (a deadlock shows as a value near the run length).
    pub max_row_wait: f32,
    /// Vehicle-steps spent held by the player ahead.
    pub behind_player: u64,
    /// Vehicles standing behind the player right now, and the most at once.
    pub queued: u32,
    pub peak_queued: u32,
    /// Smallest room between a vehicle's front and the parked player's vehicle along its lane, meters.
    pub min_player_gap: f32,
    /// Times a vehicle's rectangle came to overlap the player's: all of them,
    /// and those where the player had been standing (the vehicle drove into it).
    pub touches: u64,
    pub drove_into_player: u64,
    /// Where the last of those happened.
    pub drove_into_at: [f64; 3],
    pub stop_rules_served: u64,
    /// Smallest bumper gap between two vehicles of one lane chain, meters.
    pub min_gap: f32,
    pub candidates: u32,
    /// Sum and count of the applied lateral offset of vehicles above 5 m/s, sampled every step (spec 18.7 check 17).
    pub lat_sum: f64,
    pub lat_n: u64,
    /// Lane changes started (lane_wire.rs) and meters driven on lanes of a road with two or more lanes in their direction.
    pub lane_changes: u64,
    pub multilane_m: f64,
    /// The same two counts for vehicles within the measurement window (stock's 400 m reading window); measurement only.
    pub win_lane_changes: u64,
    pub win_multilane_m: f64,
    /// Meters driven in the window on lanes (edges) of 80 m or more of any kind: stock's window km definition (27.77 item 5); measurement only.
    pub win_long_m: f64,
    /// Meters driven in the window by speed band (m/s: 0, 5, 10, 15, 20, 25, 30 and up), all lanes; and meters and seconds on the probe lanes (`OTS_TRAFFIC_PROBE_EDGES`). Measurement only.
    pub win_band_m: [f64; 7],
    pub probe_m: f64,
    pub probe_s: f64,
    /// Route tasks created, tasks that ran out of patience, and ticks where the planned next road lane had another index.
    pub lc_tasks: u64,
    pub lc_failed: u64,
    pub lc_delta_ticks: u64,
    /// Overtake tasks opened by the held-up timer (27.5), and of them those that pulled out to the left lane.
    pub overtakes: u64,
    pub overtake_pulls: u64,
    /// Lanes a vehicle came onto whose chain ends within 250 m (6.11), and of them those with a sibling that continues.
    pub route_no_path: u64,
    pub route_sibling: u64,
    /// Vehicle ticks seen by the lane change tick, and of them those holding a route record (27.17 share).
    pub rec_samples: u64,
    pub rec_held: u64,
    /// Ticks holding a record inside the box of `OTS_TRAFFIC_REC_BOX=x0,x1,z0,z1` (27.19 gate).
    pub rec_in_box: u64,
}

pub struct Sim {
    /// First overlaps, one line each (the two vehicles, lanes and states).
    pub overlap_log: Vec<String>,
    /// `OTS_TRAFFIC_BIRTH_TRACE` set (read once): one `birth` line per successful spawn on stdout (27.24 item 11). Tests also keep the lines.
    pub birth_trace: bool,
    /// Set by a prefab point's attempt for the spawn that follows: the lane of chained curves the spawn runs along (27.56).
    spawn_chain: Option<(Vec<(u32, f32)>, f32)>,
    #[cfg(test)]
    pub birth_log: Vec<String>,
    /// Merge-object participant scans made for the lane-join word (an O(vehicles) scan each); counted for the test of C9-FIX 2.
    #[cfg(test)]
    pub merge_scans: std::sync::atomic::AtomicU64,
    /// Stock AI lane changes (`lane_wire.rs` over `lane_change.rs`, spec 23 to 25, per-tick 24.3); `OTS_TRAFFIC_LANE_CHANGES=0` turns them off.
    pub lane_changes: bool,
    roads: crate::sim::lane_wire::Roads,
    graph: Arc<Graph>,
    signals: Arc<SignalSet>,
    kinds: Vec<Kind>,
    cars: [Car; MAX_VEHICLES],
    /// 27.72 item 6: when set, a pool slot takes the class of the birth (a template kind of that class), so no birth is refused
    /// for want of a slot of its class; stock has no class limit but the rule counters. Off in the game (its slots are bound to models).
    class_free: Option<[Vec<Kind>; 2]>,
    target: usize,
    candidates: Vec<u32>,
    candidates_at: [f64; 2],
    /// Per candidate lane: its item's bound on the four horizontal axes (x, z, (x+z)/2, (x-z)/2; min, max each), world metres.
    cand_bound: Vec<[f64; 8]>,
    /// Seconds to the next 1 s rebuild of the spawn points (2.2).
    points_clock: f32,
    /// Each graph item's place in the gather tree walk (27.75), built on first use.
    tree_rank: std::sync::OnceLock<Vec<u32>>,
    prefab_index: std::sync::OnceLock<PrefabIndex>,
    prefab: PrefabSet,
    /// Spawn and remove zones (spec A 1), updated every 0.1 s.
    zones: Zones,
    zone_clock: f32,
    /// Spawn pause after a junction gridlock (spec 3.5, 18.16.2); nothing starts it until junction slots exist.
    calm: crate::calm::Calm,
    /// Junction conflict objects (traffic.md 10, traffic-complete 22). `None` until the caller installs them; with none the step is unchanged.
    conflicts: Option<Arc<ConflictMap>>,
    /// Right of way at junction slots on (the default). Off: conflict objects are ignored.
    row: bool,
    pub row_trace: bool,
    /// The active camera's ground position and forward; the truck's when never set.
    camera: Option<([f64; 2], [f32; 2])>,
    /// Measurement window (center x,z; radius m) for the window counters of `Stats`; never read by the simulation.
    pub window: Option<([f64; 2], f64)>,
    time: f64,
    rng: u64,
    /// Name index of the `stop` traffic rule token, `u16::MAX` if the graph has none.
    stop_rule: u16,
    /// `stop` rule: seconds to stand, and the speed that counts as standing (m/s).
    stop_time: f32,
    stop_speed: f32,
    ahead: [LanePoint; AHEAD_POINTS],
    /// Seconds the player has been standing.
    player_still: f32,
    /// Bit per pool slot: its rectangle overlaps the player's now.
    touching: u64,
    /// Each edge's lane index and lane count in its direction (`lanes::lane_slots`).
    slots: Vec<(u8, u8)>,
    /// Road lanes grouped into chains (27.19): the route search, the record tail and the 27.12 rule 1 length work on chains.
    pub(crate) chains: crate::route::Chains,
    /// Country speed limits, when the caller gave them ([`Sim::set_limits`]); else the graph's rural limits.
    limits: Option<Limits>,
    /// Speed rules of the road lanes for the AI latch (posted.rs); none = the country table alone.
    posted: Option<Arc<posted::Table>>,
    /// Diagnostic: lane edges whose mean speed is read (`Stats::probe_m` over `probe_s`).
    pub probe_edges: Vec<u32>,
    /// The traffic vehicle type names by the vehicle `vtype` number (the density rules' types), for the speed-rule class sets.
    type_names: Vec<String>,
    /// Stock spawn density rules (spec A 3), when loaded; else the pool is topped up to `target`.
    density: Option<Density>,
    /// Per graph edge: the density rules its lane type carries (bit i = rule i).
    edge_rules: Vec<u32>,
    /// Per rule: spawn timer, seconds, and tokens by lane count 1..=8.
    timers: Vec<crate::timers::RuleTimer>,
    /// Spawns owed after a retry-class result at a spot (6.4).
    pending: crate::spawn_check::PendingList,
    /// Seconds since the last 0.1 s timer tick (5.2).
    timer_acc: f32,
    /// Per rule and group (lane count, capped at 3): the candidate index of each registered point, in registration order.
    rule_points: Vec<[Vec<u32>; 3]>,
    /// The persistent lists behind `rule_points` (27.73): slots kept between rebuilds, swap-remove on release, append at the tail.
    rule_lists: Vec<crate::point_list::PointLists>,
    /// Per density rule: its vehicle type's number (count limits are per type, part A 3.4) and that type in the mix.
    rule_types: Vec<u16>,
    /// The start fill has run (10.5, 27.44); `fill_active`: inside it, where the zone keep test does not apply.
    fill_done: bool,
    fill_active: bool,
    /// Rule mask per vehicle type (bit r for rule r), for the area-over-lane replacement.
    type_masks: Vec<u32>,
    /// Per rule: the rule-string flags the gather needs (3.2, 3.4, 3.6.1).
    rule_flags: Vec<crate::gather::RuleFlags>,
    rule_mix: Vec<Option<u16>>,
    /// Stock vehicle choice (mix.rs); without it the pool slot's model is the vehicle.
    mix: Option<Arc<crate::mix::Mix>>,
    /// Spawns per vehicle-type number, for the run report.
    pub type_spawns: Vec<(String, u32)>,
    /// Spawns per mix vehicle (index into `Mix::vehicles`).
    pub vehicle_spawns: Vec<u32>,
    /// Per spawn candidate: lane and area density rules.
    cand_rules: Vec<u32>,
    /// Prepared vehicles waiting for their models (traffic-complete 6.2, 6.3); pre-sized so a prepare never allocates in a frame.
    prepared: crate::spawn_check::PreparedCache,
    /// Previous lanes of every edge (continue links reversed), CSR: `prev_at[e]..prev_at[e + 1]` into `prev` (traffic-complete 6.7).
    prev_at: Vec<u32>,
    /// Reused occupant lists for the spawn free-space query (no allocation per attempt).
    occ_buf: Vec<crate::spawn_check::Occupant>,
    occ_tmp: Vec<crate::spawn_check::Occupant>,
    prev: Vec<u32>,
    /// World rules near spawn spots: (kind, position). traffic-complete 6.10; ours has no source for them yet (C-P2-10, C-P2-22).
    world_rules: Vec<(String, [f64; 3])>,
    /// Rules whose vehicle type a road lane asks for (traffic-complete 3.1), bit r for rule r.
    road_asked: u32,
    /// Per edge: the rules whose vehicle type the lane's access word admits (27.29, 27.30); `road_asked` for lanes without one.
    edge_asked: Vec<u32>,
    /// Per edge: for a prefab curve whose rule has its own access word, the rules whose vehicle type that word admits (6.11a item 1, 27.30 item 5).
    edge_curve: Vec<Option<u32>>,
    /// Per Traffic Area of the signal set: its density rules and urban flag.
    area_masks: Vec<(u32, bool)>,
    /// Lane flag bit 20 (traffic-complete 27.13) per edge: 0 not read yet, 1 rural, 2 urban. Read once per edge, at its start.
    urban_lane: Vec<std::sync::atomic::AtomicU8>,
    /// Game hour (0..24) for the rule tables; ours: 12:00 until the game clock is handed in.
    hour: f32,
    pub stats: Stats,
}
/// The gather bound of map item `item` (27.49 item 1): its stored box, or `union` (its lane polylines on the four horizontal
/// axes) padded by [`EMPTY_BOX_PAD`] when the map record has none.
/// Each graph item's place in the gather tree walk (27.75 items 5, 6, 8): the tree is built flat over all items in graph order from the centres of their stored bounds.
fn gather_ranks(g: &Graph) -> Vec<u32> {
    let c: Vec<[f32; 3]> = g.items.iter().map(|it| { let k = it.kdop; [(k[0] + k[5]) * 0.5, (k[1] + k[6]) * 0.5, (k[2] + k[7]) * 0.5] }).collect();
    crate::point_list::tree_rank(&c)
}

fn item_box(g: &Graph, item: u32, union: [f64; 8]) -> [f64; 8] {
    if let Some(stored) = g.items.get(item as usize).and_then(wts_nav::ItemInfo::horizontal_bound) {
        return stored;
    }
    let mut b = union;
    for (j, v) in b.iter_mut().enumerate() {
        *v += if j % 2 == 0 { -EMPTY_BOX_PAD } else { EMPTY_BOX_PAD };
    }
    b
}


fn xorshift(state: &mut u32) -> u32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x.max(1);
    x
}

/// Prepared-cache capacity reserved up front (no cap in stock, 6.3; tc3t read 0 or 1 entries per rule, at most 32 rules).
const PREPARED: usize = 64;

/// Previous lanes of every edge: each continue link `a -> b` read backward, in edge order of `a`. CSR (offsets, list).
/// Built once when the sim is made, outside the frame. traffic-complete 6.7.
/// One prefab item near the player: its candidate nodes and its bound (all lanes' polylines).
struct PrefabItem {
    /// The graph item (its place in the map manager order, 27.75 item 8).
    graph_item: u32,
    nodes: Vec<[f64; 2]>,
    bound: [f64; 8],
}

/// Map-wide lookups for prefab clusters (27.76 item 3), built once: each prefab item's curve range, and which items share each map node.
struct PrefabIndex {
    /// Graph item -> (first, last) edge of its prefab curves.
    range: std::collections::HashMap<u32, (usize, usize)>,
    /// A map node (centimeters) -> the prefab items on it.
    at_node: std::collections::HashMap<[i64; 3], Vec<u32>>,
    /// Item index -> the node keys of that item.
    nodes_of: std::collections::HashMap<u32, Vec<[i64; 3]>>,
}

impl PrefabIndex {
    fn new(g: &Graph) -> Self {
        let mut range: std::collections::HashMap<u32, (usize, usize)> = std::collections::HashMap::new();
        for (i, e) in g.edges.iter().enumerate() {
            if e.kind == kind::PREFAB {
                let r = range.entry(e.item).or_insert((i, i));
                r.1 = i;
            }
        }
        let item_of_uid: std::collections::HashMap<u64, u32> = range.keys().map(|&i| (g.items[i as usize].uid, i)).collect();
        let mut at_node: std::collections::HashMap<[i64; 3], Vec<u32>> = std::collections::HashMap::new();
        let mut nodes_of: std::collections::HashMap<u32, Vec<[i64; 3]>> = std::collections::HashMap::new();
        for n in g.prefab_nodes.iter() {
            let Some(&item) = item_of_uid.get(&n.prefab) else { continue };
            let key = [(n.pos[0] * 100.0).round() as i64, (n.pos[1] * 100.0).round() as i64, (n.pos[2] * 100.0).round() as i64];
            at_node.entry(key).or_default().push(item);
            nodes_of.entry(item).or_default().push(key);
        }
        PrefabIndex { range, at_node, nodes_of }
    }

    /// A prefab curve that gives a lane (the same test the chains are built from).
    fn usable(&self, g: &Graph, i: usize) -> bool {
        let e = &g.edges[i];
        e.kind == kind::PREFAB && e.flags & eflag::NOT_ROAD_LANE == 0 && e.point_count >= 2
    }

    /// 27.76 item 3: the item and every prefab item reached through nodes it shares with another prefab item, recursively. Ascending item order.
    fn cluster(&self, item: u32) -> Vec<u32> {
        let mut seen = std::collections::BTreeSet::from([item]);
        let mut todo = vec![item];
        while let Some(i) = todo.pop() {
            for key in self.nodes_of.get(&i).into_iter().flatten() {
                for &o in &self.at_node[key] {
                    if seen.insert(o) {
                        todo.push(o);
                    }
                }
            }
        }
        seen.into_iter().collect()
    }

    /// The chains of one item's curves (27.56 / 27.57: a fork or a merge ends a part), successors not yet filled.
    fn item_lanes(&self, g: &Graph, item: u32) -> Vec<crate::prefab_points::PLane> {
        use crate::prefab_points as pp;
        let Some(&(lo, hi)) = self.range.get(&item) else { return Vec::new() };
        let mut all: Vec<u32> = (lo..=hi).filter(|&i| g.edges[i].item == item && self.usable(g, i)).map(|i| i as u32).collect();
        all.sort_by_key(|&e| (g.edges[e as usize].lane, e));
        let world = |e: u32| -> Vec<[f64; 3]> {
            let o = g.origin(g.edges[e as usize].sector);
            g.local_points(e).iter().map(|q| [o[0] + f64::from(q[0]), o[1] + f64::from(q[2]), f64::from(q[1])]).collect()
        };
        let continues = |e: u32| -> Vec<u32> { g.successors(e).iter().filter(|&&l| link::kind(l) == link::CONTINUE).map(|&l| link::edge(l)).collect() };
        pp::chains(&all, continues)
            .iter()
            .map(|chain| {
                let (mut pts, mut ys, mut parts, mut start): (Vec<[f64; 2]>, Vec<f64>, Vec<(u32, f64)>, f64) = (Vec::new(), Vec::new(), Vec::new(), 0.0);
                for &e in chain {
                    parts.push((e, start));
                    for q in world(e) {
                        let p = [q[0], q[1]];
                        if pts.last().is_none_or(|l| (l[0] - p[0]).hypot(l[1] - p[1]) > 1e-6) {
                            if let Some(l) = pts.last() {
                                start += (l[0] - p[0]).hypot(l[1] - p[1]);
                            }
                            pts.push(p);
                            ys.push(q[2]);
                        }
                    }
                }
                pp::PLane { edge: chain[0], parts, pts, ys, unlinked_start: g.edges[chain[0] as usize].start_unlinked(), succ: Vec::new(), nibble: crate::lanes::part_nibble(g, chain[0], *chain.last().expect("a chain has a curve")) }
            })
            .collect()
    }
}

/// The prefab points near the player (27.38): (item index, point), and each lane's merged rule mask.
#[derive(Default)]
struct PrefabSet {
    items: Vec<PrefabItem>,
    points: Vec<(usize, crate::prefab_points::PPoint)>,
    lane_rules: std::collections::HashMap<u32, u32>,
    /// Curve -> its lane's curves with their start distances, and the lane length, for lanes of several curves (27.56).
    chains: std::collections::HashMap<u32, (Vec<(u32, f32)>, f32)>,
}

/// 27.88 item 5: the standing-vehicle queue set is not stock's group queue and stays off.
const QUEUE_SET_READ: bool = false;

fn predecessors(g: &Graph) -> (Vec<u32>, Vec<u32>) {
    let n = g.edges.len();
    let mut count = vec![0u32; n + 1];
    for a in 0..n as u32 {
        for &l in g.successors(a) {
            if link::kind(l) == link::CONTINUE {
                count[link::edge(l) as usize + 1] += 1;
            }
        }
    }
    for i in 0..n {
        count[i + 1] += count[i];
    }
    let mut fill = count.clone();
    let mut prev = vec![0u32; count[n] as usize];
    for a in 0..n as u32 {
        for &l in g.successors(a) {
            if link::kind(l) == link::CONTINUE {
                let b = link::edge(l) as usize;
                prev[fill[b] as usize] = a;
                fill[b] += 1;
            }
        }
    }
    (count, prev)
}

/// Lanes behind (traffic-complete 6.7 [code]): only when the lane has previous lanes and `s` < 3 v0, walk back; among a lane's
/// previous lanes keep the first that allows the vehicle (a later one replaces it only with a preference mark the kept one
/// lacks, the "open" test below), a later allowed one that does not replace it sets "merge seen" (RQ-T3). A lane whose previous lanes allow
/// none: failure unless merge was seen (then the walk stops and passes). False = "disallowed previous item".
fn lanes_behind_ok(g: &Graph, prev_at: &[u32], prev: &[u32], edge: u32, s: f32, v0: f32) -> bool {
    let of = |e: u32| &prev[prev_at[e as usize] as usize..prev_at[e as usize + 1] as usize];
    if !crate::attempt::walks_behind(!of(edge).is_empty(), s, v0) {
        return true;
    }
    let (mut covered, mut lane, mut merge) = (s, edge, false);
    for _ in 0..64 {
        let list = of(lane);
        if list.is_empty() || covered >= 3.0 * v0 {
            return true;
        }
        let mut flags = [(false, false); 16];
        for (f, &p) in flags.iter_mut().zip(list) {
            // Preference mark = the lane's "open" test (RQ-T3): a road lane is open unless bit 4 of its own lane flag word is set;
            // a prefab lane also needs its curves outside the prefab's blocked-curve mask. Ours carries neither the flag word nor
            // the blocked mask, so every lane is open (stock roads with no lane flagged; which set bit 4: RUN RQ-T3D).
            *f = (drivable(g, p), true);
        }
        let (kept, m) = crate::attempt::pick_previous(&flags[..list.len().min(16)]);
        merge |= m;
        let Some(k) = kept else { return merge };
        lane = list[k];
        covered += g.edges[lane as usize].length;
    }
    true
}

/// Danger kind of a lane's traffic rule token (traffic-complete 6.9, RQ-T4): A = `road_block`, D = `single_track`. The curve
/// item (B) and the gate item (C) are not in our lane graph yet; not tested. The junction conflict object is tested by `conflict_danger` (birth_danger.rs).
fn danger_kind(name: &str) -> Option<crate::attempt::Danger> {
    match name {
        "road_block" => Some(crate::attempt::Danger::A),
        "single_track" => Some(crate::attempt::Danger::D),
        _ => None,
    }
}

/// Danger rules on the path (traffic-complete 6.9): a rule inside the body window [rear - b, front + a] refuses the spawn.
/// Our rules sit at the start of the lane that carries them (the stop rule's reading). Ours has no planned path before
/// creation, so every continuing branch within the largest reach ahead (30 m past the front) is tested. True = refused.
fn danger_on_path(g: &Graph, edge: u32, rear: f32, front: f32) -> bool {
    let hit = |e: u32, at: f32| {
        let r = g.edges[e as usize].traffic_rule;
        r != u16::MAX && danger_kind(g.name(u32::from(r))).and_then(crate::attempt::danger_window).is_some_and(|w| crate::attempt::in_window(at, rear, front, w))
    };
    if hit(edge, 0.0) {
        return true;
    }
    // (lane, path offset of its start); fixed-size stack, no heap in the frame.
    let mut stack = [(0u32, 0f32); 32];
    let mut n = 0;
    let push = |stack: &mut [(u32, f32); 32], n: &mut usize, from: u32, off: f32| {
        for &l in g.successors(from) {
            if link::kind(l) == link::CONTINUE && *n < 32 && off <= front + 30.0 {
                stack[*n] = (link::edge(l), off);
                *n += 1;
            }
        }
    };
    push(&mut stack, &mut n, edge, g.edges[edge as usize].length);
    let mut visits = 0;
    while n > 0 && visits < 64 {
        visits += 1;
        n -= 1;
        let (e, off) = stack[n];
        if hit(e, off) {
            return true;
        }
        push(&mut stack, &mut n, e, off + g.edges[e as usize].length);
    }
    false
}

fn drivable(g: &Graph, edge: u32) -> bool {
    let e = &g.edges[edge as usize];
    e.kind <= kind::PREFAB && e.flags & eflag::NOT_ROAD_LANE == 0
}

/// Position and direction at distance `s` along an edge.
fn at(g: &Graph, edge: u32, s: f32) -> ([f64; 3], [f32; 3]) {
    let e = &g.edges[edge as usize];
    let o = g.origin(e.sector);
    let pts = g.local_points(edge);
    let mut left = s.max(0.0);
    let mut last = ([0.0f32; 3], [0.0f32, 0.0, -1.0]);
    for w in pts.windows(2) {
        let d = [w[1][0] - w[0][0], w[1][1] - w[0][1], w[1][2] - w[0][2]];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if len <= 0.0 {
            continue;
        }
        let dir = [d[0] / len, d[1] / len, d[2] / len];
        if left <= len {
            let t = left / len;
            let p = [w[0][0] + d[0] * t, w[0][1] + d[1] * t, w[0][2] + d[2] * t];
            return ([o[0] + f64::from(p[0]), f64::from(p[1]), o[1] + f64::from(p[2])], dir);
        }
        left -= len;
        last = (w[1], dir);
    }
    if pts.len() == 1 {
        last.0 = pts[0];
    }
    ([o[0] + f64::from(last.0[0]), f64::from(last.0[1]), o[1] + f64::from(last.0[2])], last.1)
}

/// Whether the last `meters` of a chain of lanes run straight: no piece turned
/// more than 2.5 degrees from the last one. `chain` is in driving order and
/// may start with `NONE` (lane not known); what is known is judged.
fn straight_end(g: &Graph, chain: &[u32], meters: f32) -> bool {
    let mut last: Option<[f32; 2]> = None;
    let mut left = meters;
    for &edge in chain.iter().rev() {
        if edge == NONE {
            break;
        }
        let pts = g.local_points(edge);
        for w in pts.windows(2).rev() {
            let d = [w[1][0] - w[0][0], w[1][2] - w[0][2]];
            let len = d[0].hypot(d[1]);
            if len < 0.05 {
                continue;
            }
            let d = [d[0] / len, d[1] / len];
            let l = *last.get_or_insert(d);
            if (d[0] * l[1] - d[1] * l[0]).abs() > 0.044 || d[0] * l[0] + d[1] * l[1] < 0.0 {
                return false;
            }
            left -= len;
            if left <= 0.0 {
                return true;
            }
        }
    }
    true
}

/// Sweeps the vehicle's oriented rectangle every `SWEEP_STEP` m along `pts` up to
/// `SWEEP` m ahead, returning the distance along `pts` where the front bumper
/// first clears `part` before overlapping.
fn sweep_part(part: &Part, pts: &[LanePoint], kind: Kind, lat_margin: f32, front_margin: f32) -> Option<f32> {
    let mut own = Part { position: [0.0; 3], forward: [0.0, -1.0], front: kind.front + front_margin, back: kind.back, half_width: kind.half_width + lat_margin };
    let mut d = SWEEP_STEP;
    for w in pts.windows(2) {
        let v = [(w[1].position[0] - w[0].position[0]) as f32, (w[1].position[2] - w[0].position[2]) as f32];
        let len = v[0].hypot(v[1]);
        if len < 0.05 {
            continue;
        }
        own.forward = [v[0] / len, v[1] / len];
        while d <= w[1].distance {
            if d > SWEEP {
                return None;
            }
            let t = f64::from((d - w[0].distance) / (w[1].distance - w[0].distance).max(1e-3));
            own.position = [0, 1, 2].map(|k| w[0].position[k] + (w[1].position[k] - w[0].position[k]) * t);
            if own.overlaps(part) {
                return Some((d - SWEEP_STEP).max(0.0) + kind.front);
            }
            d += SWEEP_STEP;
        }
    }
    None
}

/// Distance along `pts` where this vehicle must stop for `part`, combining the
/// fine `SWEEP` m oriented-box sweep with the centerline `enters` check beyond it.
fn player_along(part: &Part, pts: &[LanePoint], kind: Kind, away: f32) -> Option<f32> {
    let swept_ran = away < SWEEP + part.front.max(part.back) + 5.0;
    let swept = if swept_ran { sweep_part(part, pts, kind, SIDE_ROOM, 0.2) } else { None };
    let far_enters = part.enters(kind.half_width + SIDE_ROOM, pts).filter(|&a| !swept_ran || a > SWEEP - 2.0);
    match (far_enters, swept) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl Sim {
    /// `kinds[i]` describes the model of pool slot `i`; `target` vehicles are kept alive.
    pub fn new(graph: Arc<Graph>, signals: Arc<SignalSet>, mut kinds: Vec<Kind>, target: usize, stop_params: Option<(f32, f32)>) -> Sim {
        // One kind per pool slot: `spawn` picks slots among the kinds.
        kinds.truncate(MAX_VEHICLES);
        let stop_rule = graph.names.iter().position(|n| n == "stop").map_or(u16::MAX, |i| i as u16);
        let (stop_time, stop_speed) = stop_params.unwrap_or((0.5, 0.5));
        let target = target.min(kinds.len()).min(MAX_VEHICLES);
        let edge_count = graph.edges.len();
        let slots = crate::lanes::lane_slots(&graph);
        let chains = crate::route::Chains::build(&graph, &|e| slots[e as usize].1);
        let (prev_at, prev) = predecessors(&graph);
        Sim { overlap_log: Vec::new(), spawn_chain: None,birth_trace: *BIRTH_TRACE.get_or_init(|| std::env::var_os("OTS_TRAFFIC_BIRTH_TRACE").is_some()), #[cfg(test)] birth_log: Vec::new(), #[cfg(test)] merge_scans: std::sync::atomic::AtomicU64::new(0), row_trace: std::env::var_os("OTS_TRAFFIC_ROW_TRACE").is_some(), lane_changes: std::env::var_os("OTS_TRAFFIC_LANE_CHANGES").is_none_or(|v| v != "0"), roads: lane_wire::Roads::build(&graph), graph, signals, kinds, cars: [NO_CAR; MAX_VEHICLES], class_free: None, target, candidates: Vec::with_capacity(CANDIDATES), candidates_at: [f64::NAN; 2], zones: Zones::new(), zone_clock: 0.0, calm: crate::calm::Calm::default(), conflicts: None, row: true, camera: None, window: None, time: 0.0, rng: 0x9E37_79B9_7F4A_7C15, stop_rule, stop_time, stop_speed, ahead: [LanePoint::default(); AHEAD_POINTS], player_still: 0.0, touching: 0, slots, chains, limits: None, posted: None, probe_edges: Vec::new(), type_names: Vec::new(), density: None, edge_rules: Vec::new(), timers: Vec::new(), pending: crate::spawn_check::PendingList::default(), timer_acc: 0.0, rule_points: Vec::new(), rule_lists: Vec::new(), rule_types: Vec::new(), fill_done: false, fill_active: false, type_masks: Vec::new(), rule_flags: Vec::new(), rule_mix: Vec::new(), mix: None, type_spawns: Vec::new(), vehicle_spawns: Vec::new(), cand_rules: Vec::with_capacity(CANDIDATES), cand_bound: Vec::with_capacity(CANDIDATES), points_clock: 0.0, tree_rank: std::sync::OnceLock::new(), prefab_index: std::sync::OnceLock::new(), prefab: PrefabSet::default(), prepared: crate::spawn_check::PreparedCache { entries: Vec::with_capacity(PREPARED) }, prev_at, occ_buf: Vec::with_capacity(32), occ_tmp: Vec::with_capacity(32), prev, world_rules: Vec::new(), road_asked: u32::MAX, edge_asked: Vec::new(), edge_curve: Vec::new(), area_masks: Vec::new(), urban_lane: (0..edge_count).map(|_| std::sync::atomic::AtomicU8::new(0)).collect(), hour: 12.0, stats: Stats { min_gap: f32::INFINITY, min_player_gap: f32::INFINITY, ..Stats::default() } }
    }

    /// Makes the pool class-free (27.72 item 6): the car and truck kinds in the pool become the templates a slot takes when a
    /// birth asks for the other class. Only for a pool whose slots are not bound to models (the headless one).
    pub fn set_class_free(&mut self) {
        let mut t: [Vec<Kind>; 2] = [Vec::new(), Vec::new()];
        for k in &self.kinds {
            t[usize::from(k.truck)].push(*k);
        }
        self.class_free = Some(t);
    }

    pub fn set_signals(&mut self, signals: Arc<SignalSet>) {
        self.signals = signals;
        self.refresh_areas();
    }

    /// The density rules and urban flag of each Traffic Area in the signal set; the
    /// spawn candidates are read again so they pick up the new areas.
    fn refresh_areas(&mut self) {
        let by_area = self.density.as_ref().map(|d| &d.by_area);
        self.area_masks.clear();
        for a in &self.signals.areas {
            let m = by_area.and_then(|b| b.get(&a.rule)).map_or((0u32, false), |(l, u)| (l.iter().filter(|&&r| r < 32).fold(0, |m, &r| m | 1 << r), *u));
            self.area_masks.push(m);
        }
        self.candidates_at = [f64::NAN; 2];
        self.urban_lane.iter().for_each(|c| c.store(0, std::sync::atomic::Ordering::Relaxed));
    }

    /// The rules a lane spot keeps (traffic-complete 3.3 to 3.6.1): the areas found by the octagon query become records in
    /// signal-set order (ours for the spatial index order, C-P1-6), then [`crate::gather::gather`].
    fn gather_at(&self, p: [f64; 2], lane: u32, asked: u32) -> u32 {
        let ranged = self.ranged_mask();
        let hits: Vec<crate::gather::AreaHit> = self.signals.areas.iter().zip(&self.area_masks).filter(|(a, m)| m.0 != 0 && crate::gather::octagon_meets(p, a.bounds, crate::gather::AREA_QUERY) && (a.covers(p) || ranged & m.0 != 0)).map(|(a, m)| crate::gather::AreaHit { rules: m.0, inside: a.covers(p), bbox: [a.bounds[0] as f32, a.bounds[1] as f32, a.bounds[2] as f32, a.bounds[3] as f32] }).collect();
        // traffic-complete 3.1: only the types the lane asks for get a rule, area rules included.
        crate::gather::gather(lane, &self.type_masks, &self.rule_flags, &hits) & asked
    }

    fn ranged_mask(&self) -> u32 {
        self.rule_flags.iter().enumerate().filter(|(_, f)| f.ranged).fold(0, |m, (r, _)| m | 1 << r)
    }

    /// Bit 20 of an edge, for probes (`--urban-at`).
    pub fn lane_is_urban(&self, edge: u32) -> bool {
        self.lane_urban(edge)
    }

    /// Lane flag bit 20 (traffic-complete 27.13): a Traffic Area whose rule expands to `urban_area` covers the lane. Road lanes: both ends (27.18 add. 2); prefab lanes read at the lane
    /// start (declared stand-in for the per-position test), once per edge, then cached.
    pub(crate) fn lane_urban(&self, edge: u32) -> bool {
        // Relaxed is enough: the value is a pure function of the areas, so a double compute stores the same byte, and resets take &mut self.
        use std::sync::atomic::Ordering::Relaxed;
        let Some(cell) = self.urban_lane.get(edge as usize) else { return false };
        match cell.load(Relaxed) {
            0 => {
                let first = at(&self.graph, edge, 0.0).0;
                let mut urban = self.area_cover([first[0], first[2]]).1;
                // 27.18 add. 2: a road item's lanes are urban only when BOTH end points are inside an urban area.
                // 27.28 add. 2 (RT-URBAN-PREFAB): a prefab or junction lane under 130 m is urban iff both end points lie inside the SAME urban
                // polygon (stock 346 of 348; two miss at a polygon seam). Longer prefab lanes keep the start-point test (windows inside one long
                // prefab lane are unmeasured, RT-URBAN-PREFAB2).
                let e = &self.graph.edges[edge as usize];
                if e.kind == kind::PREFAB && e.length < 130.0 {
                    let last = at(&self.graph, edge, e.length).0;
                    urban = self.one_urban_polygon([first[0], first[2]], [last[0], last[2]]);
                } else if urban && e.kind == kind::ROAD {
                    let last = at(&self.graph, edge, e.length).0;
                    urban = self.area_cover([last[0], last[2]]).1;
                }
                cell.store(1 + u8::from(urban), Relaxed);
                urban
            }
            v => v == 2,
        }
    }

    /// True when one urban Traffic Area polygon (urban_area in its rules) covers both points.
    fn one_urban_polygon(&self, a: [f64; 2], b: [f64; 2]) -> bool {
        self.signals.areas.iter().zip(&self.area_masks).any(|(poly, m)| m.1 && poly.covers(a) && poly.covers(b))
    }

    /// The area density rules and the urban flag at a ground point.
    fn area_cover(&self, p: [f64; 2]) -> (u32, bool) {
        let mut out = (0, false);
        for (a, m) in self.signals.areas.iter().zip(&self.area_masks) {
            if (m.0 != 0 || m.1) && a.covers(p) {
                out = (out.0 | m.0, out.1 || m.1);
            }
        }
        out
    }

    /// The country speed-limit tables (`Limits::load`): urban and max limits for the speed bands.
    /// The active camera, once a frame: ground position and look direction. Without
    /// it the camera zones follow the truck.
    /// Installs the junction conflict objects built from the prefab intersection records.
    pub fn set_conflicts(&mut self, map: Option<Arc<ConflictMap>>) {
        self.conflicts = map;
    }

    /// Right of way at junction slots on or off (on by default; inert without conflict objects).
    pub fn set_right_of_way(&mut self, on: bool) {
        self.row = on;
    }

    pub fn set_camera(&mut self, position: [f64; 3], forward: [f32; 3]) {
        self.camera = Some(([position[0], position[2]], [forward[0], forward[2]]));
    }

    /// The full orientations (w, x, y, z) of the camera and truck for the gather volume (2.2, 27.52); `None` keeps it level.
    pub fn set_owner_tilt(&mut self, camera: Option<[f32; 4]>, truck: Option<[f32; 4]>) {
        self.zones.tilt = [camera, truck];
    }

    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = (!limits.is_empty()).then_some(limits);
    }

    /// Stock spawning by density rules (spec A 3). At most 32 rules are used.
    /// Stock vehicle choice per spawn (mix.rs). Call before [`Self::set_density`], or call that again after.
    pub fn set_mix(&mut self, mix: Arc<crate::mix::Mix>) {
        self.vehicle_spawns = vec![0; mix.vehicles.len()];
        self.mix = Some(mix);
        if let Some(d) = &self.density {
            self.rule_mix = d.rules.iter().map(|r| self.mix.as_ref().and_then(|m| m.type_index(&r.vtype))).collect();
        }
    }

    /// The mix vehicle (index into `Mix::vehicles`) of pool slot `slot`, if it is alive and was picked by the mix.
    pub fn vehicle_of(&self, slot: usize) -> Option<u32> {
        self.cars.get(slot).filter(|c| c.alive && c.pick != u32::MAX).map(|c| c.pick)
    }

    pub fn set_density(&mut self, mut density: Density) {
        density.rules.truncate(32);
        let g = &*self.graph;
        let mask_of = |name: &str| density.by_lane.get(name).map_or(0u32, |l| l.iter().filter(|&&r| r < 32).fold(0, |m, &r| m | 1 << r));
        let by_name: Vec<u32> = g.names.iter().map(|n| mask_of(n)).collect();
        self.edge_rules = g.edges.iter().map(|e| if e.lane_type == u16::MAX { 0 } else { by_name.get(usize::from(e.lane_type)).copied().unwrap_or(0) }).collect();
        self.timers = density.rules.iter().map(|r| crate::timers::RuleTimer::new(r.lanes)).collect();
        self.pending.clear();
        self.rule_points = density.rules.iter().map(|_| Default::default()).collect();
        self.rule_lists = density.rules.iter().map(|_| Default::default()).collect();
        self.candidates_at = [f64::NAN; 2];
        self.type_spawns.clear();
        let mut names: Vec<(String, u32)> = Vec::new();
        self.rule_types = density.rules.iter().map(|r| match names.iter().position(|t| t.0 == r.vtype) {
            Some(i) => i as u16,
            None => {
                names.push((r.vtype.clone(), 0));
                names.len() as u16 - 1
            }
        }).collect();
        self.type_names = names.iter().map(|n| n.0.clone()).collect();
        self.type_masks = (0..names.len()).map(|t| self.rule_types.iter().enumerate().filter(|&(_, &v)| usize::from(v) == t).fold(0u32, |m, (r, _)| m | 1 << r)).collect();
        // traffic-complete 3.1: a road lane's access set is the `road` rule's, every type tagged `road`; the types asked are that
        // set (type numbers 0 to 39, lowest first), so a rule whose type lacks the tag gets no point on a road lane. Ours numbers
        // the types in rule order (< 32 of them); whether a Traffic Area's own access rules change the set is open (C-P1-11).
        let road_access = names.iter().enumerate().filter(|(_, (n, _))| !crate::density::NO_ROAD_TYPES.contains(&n.as_str())).fold(0u64, |m, (t, _)| m | 1 << t);
        let asked = crate::attempt::types_asked(road_access).iter().fold(0u32, |m, &t| m | self.type_masks.get(usize::from(t)).copied().unwrap_or(0));
        // 27.29 and 27.30: a road lane admits the vehicle types its lane type's access word holds (rules of other types get no point there).
        let admitted = |w: u64| density.rules.iter().enumerate().filter(|(_, r)| density.type_bits.get(&r.vtype).is_some_and(|&b| wts_world::access_word::AccessDefs::admits(w, b))).fold(0u32, |m, (i, _)| m | 1 << i);
        let word_mask: Vec<Option<u32>> = g.names.iter().map(|n| density.lane_access.get(n.strip_prefix("traffic_lane.").unwrap_or(n)).map(|&w| admitted(w))).collect();
        // A prefab curve takes the word of its own access rule (27.30 item 5); no rule, or a rule without a word of its own, admits every type.
        self.edge_curve = g.edges.iter().map(|e| if e.kind == kind::PREFAB { g.names.get(usize::from(e.traffic_rule)).and_then(|n| density.curve_access.get(n)).map(|&w| admitted(w)) } else { None }).collect();
        self.edge_asked = g.edges.iter().enumerate().map(|(i, e)| if e.kind == kind::ROAD && e.lane_type != u16::MAX { word_mask.get(usize::from(e.lane_type)).copied().flatten().unwrap_or(asked) } else { asked & self.edge_curve[i].unwrap_or(u32::MAX) }).collect();
        for ((r, e), a) in self.edge_rules.iter_mut().zip(g.edges.iter()).zip(&self.edge_asked) {
            if e.kind == kind::ROAD {
                *r &= *a;
            }
        }
        self.road_asked = asked;
        self.prepared.clear();
        self.type_spawns = names;
        self.rule_flags = density.rules.iter().map(|r| crate::gather::RuleFlags { exclusive: r.exclusive, ranged: r.ranged }).collect();
        self.rule_mix = density.rules.iter().map(|r| self.mix.as_ref().and_then(|m| m.type_index(&r.vtype))).collect();
        self.density = (!density.is_empty()).then_some(density);
        self.refresh_areas();
    }

    /// World rules near spawn spots, (kind, position): traffic-complete 6.10 refuses a spawn within the kind's radius.
    pub fn set_world_rules(&mut self, rules: Vec<(String, [f64; 3])>) {
        self.world_rules = rules;
    }

    /// Another random stream for repeat runs (tooling: `wts-traffic run --seed N`). Seed 0 keeps the default stream.
    pub fn set_seed(&mut self, seed: u64) {
        if seed != 0 {
            let z = (seed.wrapping_add(0x9E37_79B9_7F4A_7C15) ^ (seed << 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            self.rng ^= z | 1;
        }
    }

    /// The game hour for the density tables, 0..24.
    pub fn set_hour(&mut self, hour: f32) {
        self.hour = hour.rem_euclid(24.0);
    }

    #[cfg(test)]
    pub(crate) fn hour_for_test(&self) -> f32 {
        self.hour
    }

    /// The speed-limit inputs of a road lane; `None` for lanes without them
    /// (prefab curves), where the vehicle keeps the last lane's.
    fn lane_limits(&self, edge: u32, truck: bool) -> Option<LaneLimits> {
        let g = &*self.graph;
        let e = &g.edges[edge as usize];
        if e.kind != kind::ROAD {
            return None;
        }
        let (k, n) = self.slots[edge as usize];
        let class = (e.lane_type != u16::MAX).then(|| wts_nav::build::speed_class(&g.names[usize::from(e.lane_type)]));
        let (car, own) = match (&self.limits, class) {
            (Some(l), Some(class)) if e.country != 0 => {
                let (c, t) = l.get(e.country, class);
                (c, if truck { t } else { c })
            }
            _ => {
                if e.speed_kph == 0 {
                    return None;
                }
                let car = f32::from(e.speed_kph) / 3.6;
                let own = if truck && e.truck_kph > 0 { f32::from(e.truck_kph) / 3.6 } else { car };
                let lim = |v: f32| crate::limits::Limit { rural: v, urban: v, max: f32::INFINITY };
                (lim(car), lim(own))
            }
        };
        // Urban: a covering Traffic Area whose rules include `urban_area` (spec 3.4).
        let urban = self.lane_urban(edge);
        Some(LaneLimits { posted_default: car.posted(urban), cap_default: car.max, posted_own: own.posted(urban), cap_own: own.max, urban, k, n, no_speed_class: false })
    }

    pub fn time(&self) -> f64 {
        self.time
    }

    fn random(&mut self) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 32) as u32
    }

    /// The lanes vehicles may appear on: road lanes near the player. Not only the drivable group: stock gathers every lane item (27.44).
    fn refresh_candidates(&mut self, player: &Player) {
        let p = [player.position[0], player.position[2]];
        if (p[0] - self.candidates_at[0]).hypot(p[1] - self.candidates_at[1]) < 150.0 {
            return;
        }
        wts_trace::zone!("traffic candidates");
        self.candidates_at = p;
        self.candidates.clear();
        self.cand_rules.clear();
        let g = &*self.graph;
        let reach = SECOND_REACH;
        for (si, sector) in g.sectors.iter().enumerate() {
            let (x0, z0) = (f64::from(sector.x) * wts_nav::SECTOR_SIZE, f64::from(sector.z) * wts_nav::SECTOR_SIZE);
            if x0 > p[0] + reach || x0 + wts_nav::SECTOR_SIZE < p[0] - reach || z0 > p[1] + reach || z0 + wts_nav::SECTOR_SIZE < p[1] - reach {
                continue;
            }
            debug_assert!(g.edges[sector.edge_start as usize].sector == si as u32 || sector.edge_count == 0);
            for edge in sector.edge_start..sector.edge_start + sector.edge_count {
                let e = &g.edges[edge as usize];
                if e.kind != kind::ROAD || e.flags & eflag::NOT_ROAD_LANE != 0 || e.point_count < 2 {
                    continue;
                }
                let first = g.points[e.first_point as usize];
                if (x0 + f64::from(first[0]) - p[0]).hypot(z0 + f64::from(first[2]) - p[1]) < if e.start_unlinked() { reach } else { REACH } && self.candidates.len() < CANDIDATES {
                    self.candidates.push(edge);
                    let lane = self.edge_rules.get(edge as usize).copied().unwrap_or(0);
                    // 3.3 to 3.6: lane rules, area records (query order), overlap pass and merge per vehicle type.
                    let rules = if self.density.is_some() { self.gather_at([x0 + f64::from(first[0]), z0 + f64::from(first[2])], lane, self.edge_asked.get(edge as usize).copied().unwrap_or(self.road_asked)) } else { 0 };
                    self.cand_rules.push(rules);
                }
            }
        }
        self.build_prefab(p);
        self.item_bounds();
        self.register_points();
        self.stats.candidates = self.candidates.len() as u32;
    }

    fn spawn(&mut self, player: &Player, dt: f32) {
        if self.candidates.is_empty() {
            return;
        }
        if self.density.is_some() {
            self.spawn_by_rules(player, dt);
            return;
        }
        for _ in 0..8 {
            let alive = crate::life::global_count(self.cars.iter().filter(|c| c.alive).count());
            if alive >= self.target {
                return;
            }
            let pick = self.random() as usize % self.candidates.len();
            let edge = self.candidates[pick];
            self.try_spawn_at(player, edge, None, None);
        }
    }

    /// Stock spawning (traffic-complete 5.1 to 5.3, 4.2; part A 3.3 to 3.5): one [`crate::timers::RuleTimer`] per
    /// rule, ticked every 0.1 s while the rule's vehicle type is under its count limit; its expiry walks the groups
    /// of registered points (`rule_points`) and tries the spawn at each ([`Sim::attempt_point`]). Ours: the pool
    /// size caps the global limit (stock 50 x g_traffic), the crash calm scales only the per-rule limit (4.2, 4.3; idle until junction slots
    /// report); the model wait runs through the prepared cache (6.2, 6.3: a new entry is ready on its second frame poll, so every
    /// first attempt of a rule ends `ModelNotReady` with the 1.0 s timer).
    fn spawn_by_rules(&mut self, player: &Player, dt: f32) {
        let Some(density) = self.density.take() else { return };
        self.timer_acc += dt;
        let mut ticks = 0;
        while self.timer_acc >= crate::timers::TICK && ticks < 10 {
            self.timer_acc -= crate::timers::TICK;
            ticks += 1;
            // traffic-complete 4.3, 6.5 step 2: the global test uses G unscaled; crash calm reaches only the per-rule L (4.2: Gs = trunc(G f_calm)).
            let global = global_limit(G_TRAFFIC).min(self.kinds.len());
            let gs = ((global_limit(G_TRAFFIC) as f32 * self.calm.limit_scale()) as usize).min(self.kinds.len());
            let m = speed_factor(self.zones.player_speed());
            if !self.fill_done && !self.candidates.is_empty() {
                self.fill_done = true;
                self.start_fill(player, &density, global, gs);
            }
            self.run_pending(player, &density, global, gs);
            for (r, rule) in density.rules.iter().enumerate() {
                let live = self.cars.iter().filter(|c| c.alive && c.vtype == self.rule_types[r]).count();
                let (f, n) = rule.at(self.hour);
                // 5.2 step 2: only the rule's type count gates the timer; the global count is checked per attempt.
                let gate = live < count_limit(n, G_TRAFFIC, f32::INFINITY, gs);
                let mut timer = std::mem::take(&mut self.timers[r]);
                let mut rs = self.random() | 1;
                let mut rng = || (xorshift(&mut rs) >> 8 & 0x7FFF) as u16;
                if timer.tick(gate, || crate::timers::spawn_rate(f, m, 1.0, 1.0), &mut rng) {
                    let _ = timer.expire(&mut rng, |group, point, index| self.attempt_point(player, r, rule, group, point, index, global));
                }
                self.timers[r] = timer;
            }
        }
        self.density = Some(density);
    }

    /// Traffic-complete 10.5 (27.44): at world ready, once, n = trunc(G f_calm) (at most 50) placements. Each one takes a random
    /// registered lane spot and goes through the same spawn check as a rule attempt: G world-wide (6.5 step 2), the rule's own
    /// type limit (step 3), free space, danger rules. The prepared-vehicle cache is not used (the load wait readies the models, and
    /// the stock fill log has no model-not-ready refusals) and the zone keep test is off: the fill ran before any zone existed and
    /// stock placed some at 1012 and 1065 m, which the first removal visit took out (10.5 item 7, X3). STUB, unread: which rule
    /// "the rule looked up at the spot" (6.1 step 1) names when several rules carry the lane: ours draws one uniformly from the
    /// lane's rule set. Reader question RT-FILL-RULE: the lookup order and the type of the first placements.
    fn start_fill(&mut self, player: &Player, density: &Density, global: usize, gs: usize) {
        let n = ((global_limit(G_TRAFFIC) as f32 * self.calm.limit_scale()) as usize).min(50);
        self.fill_active = true;
        for _ in 0..n {
            self.stats.fill_attempts += 1;
            if self.candidates.is_empty() {
                continue;
            }
            let ci = self.random() as usize % self.candidates.len();
            let mask = self.cand_rules[ci];
            if mask == 0 {
                continue;
            }
            let pick = self.random() % mask.count_ones();
            let r = (0..32).filter(|b| mask >> b & 1 != 0).nth(pick as usize).unwrap_or(0);
            let edge = self.candidates[ci];
            let s = (self.random() % 1024) as f32 / 1024.0 * self.graph.edges[edge as usize].length;
            if crate::life::global_count(self.cars.iter().filter(|c| c.alive).count()) >= global {
                continue;
            }
            let rule = &density.rules[r];
            let (_, nr) = rule.at(self.hour);
            let live = self.cars.iter().filter(|c| c.alive && c.vtype == self.rule_types[r]).count();
            if live >= count_limit(nr, G_TRAFFIC, f32::INFINITY, gs) {
                continue;
            }
            if self.try_spawn_at_s(player, edge, Some(s), Some(rule.truck), Some((r, rule.tags.as_str()))) == Spawn::Created {
                self.stats.fill_placed += 1;
            }
        }
        self.fill_active = false;
    }

    /// One spawn attempt at registered point `point` of `group` for rule `r` (5.3 step 3): the lane draw's `index`
    /// (0 the outermost) names the lane of that road side; it must carry the rule (the access-set test), then the
    /// attempt runs (6.1, then the spawn check of [`Sim::try_spawn_at_s`]).
    fn attempt_point(&mut self, player: &Player, r: usize, rule: &crate::density::Rule, group: usize, point: usize, index: u8, global: usize) -> crate::timers::Attempt {
        use crate::timers::Attempt;
        // 27.66 item 5: no chain survives from an earlier attempt; a prefab lane of this attempt sets one just before its spawn.
        self.spawn_chain = None;
        let mut chain = None;
        let Some(&raw) = self.rule_points[r][group - 1].get(point) else { return Attempt::Fail };
        let (edge, s) = if raw & PREFAB != 0 {
            // 5.3 step 3: the lanes of the point that carry the rule, ascending; index i is the lane at k - 1 - i.
            let pt = &self.prefab.points[(raw & !PREFAB) as usize >> 1].1;
            let lanes: Vec<(u32, f32)> = pt.lanes.iter().copied().filter(|l| self.prefab.lane_rules.get(&l.0).is_some_and(|m| m & 1u32 << r != 0)).collect();
            if lanes.is_empty() {
                return Attempt::Fail;
            }
            let (e, s) = lanes[lanes.len() - 1 - usize::from(index).min(lanes.len() - 1)];
            match self.prefab.chains.get(&e) {
                Some((parts, total)) => {
                    let start = parts.iter().find(|p| p.0 == e).map_or(0.0, |p| p.1);
                    chain = Some((parts.clone(), *total));
                    (parts[0].0, start + s)
                }
                None => (e, s),
            }
        } else {
            let (ci, second) = (raw & !SECOND, raw & SECOND != 0);
            let edge = self.candidates[ci as usize];
            let (_, n) = self.slots[edge as usize];
            let want = n.clamp(1, 8).saturating_sub(index).max(1);
            let Some(lane) = self.candidates.iter().position(|&c| {
                let (s, cn) = self.slots[c as usize];
                self.same_side(c, edge) && s == want && cn == n
            }) else { return Attempt::Fail };
            if self.cand_rules[lane] & 1u32 << r == 0 {
                return Attempt::Fail;
            }
            let edge = self.candidates[lane];
            (edge, if second { 0.0 } else { self.spawn_spot(edge, self.list_of(lane) == Some(true)) })
        };
        // traffic-complete 6.1 steps 3 and 4 with 6.5 step 0: a ready prepared vehicle of this rule, else a new one is prepared
        // and the attempt ends "model not ready" (6.2: preparing never loads the model; timer 1.0 s, no token). Ours: the match
        // test of step 3 has no region or trailer input, and the vehicle pick stays at creation.
        let Some(ready) = self.prepared.find_ready(r, |_| true) else {
            self.prepared.prepare(r);
            return Attempt::ModelNotReady;
        };
        // 6.1 step 5: a spawn is already pending here.
        if self.pending.pending_at(edge, s, r) {
            return Attempt::Fail;
        }
        // 6.5 step 2: live (all types) below G, unscaled.
        if crate::life::global_count(self.cars.iter().filter(|c| c.alive).count()) >= global {
            return Attempt::Fail;
        }
        self.spawn_chain = chain.clone();
        match self.try_spawn_at_s(player, edge, Some(s), Some(rule.truck), Some((r, rule.tags.as_str()))) {
            // 6.1 step 6: on create the vehicle leaves the cache.
            Spawn::Created => {
                self.prepared.take(ready);
                Attempt::Create
            }
            // 6.1 step 7: a retry-class result from a spawn point opens a record or adds 1 to its counter.
            Spawn::Retry => {
                self.pending.retry(edge, s, r, chain);
                Attempt::Fail
            }
            Spawn::Fail => Attempt::Fail,
        }
    }

    /// The spawn point of a lane (traffic-complete 2.2 candidate, road and short items; 27.32 item 5): the point at t = 0.5 of the lane,
    /// slid only on lanes longer than Z = remove_max - spawn_max of the owner zone of the item's list (`back`: B_cam, 150 m, reversed
    /// forward; else F_cam, 200 m; 2.2, 27.53). Past remove_max the point moves by
    /// min(1.5 (d - remove_max) / L, 0.5) against the road direction's dot with the owner's forward axis; at the moved point, inside
    /// spawn_max it moves by min(1.5 (spawn_max - d) / L, 0.5) along that direction. Stock's item runs one way, so lane and item
    /// direction give the same place. The vehicle origin then moves along the lane to fit (6.6, in `try_spawn_at_s`).
    fn spawn_spot(&self, edge: u32, back: bool) -> f32 {
        let length = self.graph.edges[edge as usize].length;
        let z = &self.zones.z[if back { crate::zones::B_CAM } else { crate::zones::F_CAM }];
        if length <= z.remove_max - z.spawn_max {
            return 0.5 * length;
        }
        let probe = |t: f32| {
            let (p, dir) = at(&self.graph, edge, t * length);
            ((p[0] - z.position[0]).hypot(p[2] - z.position[1]) as f32, dir[0] * z.forward[0] + dir[2] * z.forward[1])
        };
        let mut t = 0.5f32;
        let (d, g) = probe(t);
        if d > z.remove_max {
            t = 0.5 - (1.5 * (d - z.remove_max) / length).min(0.5).copysign(g);
        }
        let (d, g) = probe(t);
        if d < z.spawn_max {
            t += (1.5 * (z.spawn_max - d) / length).min(0.5).copysign(g);
        }
        t.clamp(0.0, 1.0) * length
    }

    /// A random spot on the lane, 2 m from either end (ours).
    fn draw_spot(&mut self, edge: u32) -> f32 {
        let length = self.graph.edges[edge as usize].length;
        2.0 + (self.random() % 1024) as f32 / 1024.0 * (length - 4.0).max(0.0)
    }

    /// 6.4 on each 0.1 s tick: every record tries its spot again, outside its rule's timer and spending no token, under
    /// the same limits. A retry-class result leaves it; any other result takes 1 off its count.
    fn run_pending(&mut self, player: &Player, density: &Density, global: usize, gs: usize) {
        let cands = &self.candidates;
        self.pending.retain_lanes(|l| cands.contains(&l));
        let mut i = 0;
        while i < self.pending.records.len() {
            let rec = self.pending.records[i].clone();
            let rule = &density.rules[rec.rule];
            let live = self.cars.iter().filter(|c| c.alive).count();
            let of_type = self.cars.iter().filter(|c| c.alive && c.vtype == self.rule_types[rec.rule]).count();
            let (_, n) = rule.at(self.hour);
            // 6.4: a record runs only when a ready prepared vehicle of its rule exists; with none nothing changes.
            let Some(ready) = self.prepared.find_ready(rec.rule, |_| true) else {
                i += 1;
                continue;
            };
            let limited = live >= global || of_type >= count_limit(n, G_TRAFFIC, f32::INFINITY, gs);
            // 27.66 item 5: a prefab lane retries along its whole chain.
            self.spawn_chain = if limited { None } else { rec.chain.clone() };
            let result = if limited { Spawn::Fail } else { self.try_spawn_at_s(player, rec.lane, Some(rec.pos), Some(rule.truck), Some((rec.rule, rule.tags.as_str()))) };
            if result == Spawn::Created {
                self.prepared.take(ready);
            }
            let before = self.pending.records.len();
            self.pending.settle(i, result == Spawn::Retry);
            if self.pending.records.len() == before {
                i += 1;
            }
        }
    }

    /// Both edges are lanes of one road item running the same way.
    fn same_side(&self, a: u32, b: u32) -> bool {
        let g = &*self.graph;
        let (ea, eb) = (&g.edges[a as usize], &g.edges[b as usize]);
        if ea.item != eb.item {
            return false;
        }
        let dir = |e: u32| {
            let p = g.local_points(e);
            [p[p.len() - 1][0] - p[0][0], p[p.len() - 1][2] - p[0][2]]
        };
        let (da, db) = (dir(a), dir(b));
        da[0] * db[0] + da[1] * db[1] >= 0.0
    }

    /// The bound of each candidate's item (2.2 gather, 27.49 item 1): the box the map file stores for the item, ten f32 on the axes x, y,
    /// z, (x+z)/2, (x-z)/2 (`ItemHeader.kdop`; here the four horizontal ones, as our zones carry no height), the editor's 0.125 m pad
    /// already in it. An item with no stored box gets its lane polylines plus [`EMPTY_BOX_PAD`].
    fn item_bounds(&mut self) {
        let g = &*self.graph;
        let mut by_item: std::collections::HashMap<u32, [f64; 8]> = std::collections::HashMap::new();
        for &c in &self.candidates {
            let e = &g.edges[c as usize];
            let o = g.origin(e.sector);
            let pts: Vec<[f64; 2]> = g.local_points(c).iter().map(|p| [o[0] + f64::from(p[0]), o[1] + f64::from(p[2])]).collect();
            let b = crate::zones::bound_of(&pts);
            by_item.entry(e.item).and_modify(|u| (0..4).for_each(|a| (u[2 * a], u[2 * a + 1]) = (u[2 * a].min(b[2 * a]), u[2 * a + 1].max(b[2 * a + 1])))).or_insert(b);
        }
        self.cand_bound = self.candidates.iter().map(|&c| item_box(g, g.edges[c as usize].item, by_item[&g.edges[c as usize].item])).collect();
    }

    /// 2.2 / 27.36: the point of candidate `ci` exists only when its item bound meets the gather volume of a zone pair and the
    /// pair's own accept test passes at the candidate point (`spawn_spot`). The front list goes first; an item in it leaves the
    /// back list whether or not its point is accepted. No list is tested by the other pair.
    /// 27.61: the records of candidate `ci`'s point: the zones of its list's pair whose volume meets the item (0, 1 or 2), when the point exists.
    fn point_copies(&self, ci: usize) -> u8 {
        match self.list_of(ci) {
            Some(back) if self.point_exists(ci) => self.zones.gather_count(back, &self.cand_bound[ci]),
            _ => 0,
        }
    }

    fn point_exists(&self, ci: usize) -> bool {
        let Some(back) = self.list_of(ci) else { return false };
        let edge = self.candidates[ci];
        let spot = self.spawn_spot(edge, back);
        if self.road_lane_too_short(edge, spot) {
            return false;
        }
        let (p, dir) = at(&self.graph, edge, spot);
        self.zones.accepts_list(back, [p[0], p[2]], [dir[0], dir[2]])
    }

    /// 2.3 items 2 and 3 (27.59 item 1): a road lane is kept at its point only when more than 15 m of it lie past the point; a road item
    /// has no same-item successor, so nothing rescues a shorter lane and the point is thrown away ("this traffic item is too short").
    /// Prefab lanes are parts and keep their own chain rule (27.57). Ours measures the lane from the point toward its end.
    fn road_lane_too_short(&self, edge: u32, spot: f32) -> bool {
        let e = &self.graph.edges[edge as usize];
        e.kind == kind::ROAD && e.length - spot <= LANE_PAST_POINT_MIN
    }

    /// 2.2 item 5g second source: a lane whose start node has no item beyond (the node-link flag, 27.45); its start node is a point when any zone's
    /// keep test (10.3) keeps a 50 km/h vehicle there driving along the lane. No spawn_min, no cone (27.37).
    fn second_point_exists(&self, ci: usize) -> bool {
        let edge = self.candidates[ci];
        let e = &self.graph.edges[edge as usize];
        if !e.start_unlinked() {
            return false;
        }
        // A road item gives a free-end point only when its flag words allow it (27.50 item 7; the lane exists, so its list is not empty).
        if e.kind == kind::ROAD && self.graph.items.get(e.item as usize).is_some_and(|it| !crate::road_end::point_allowed(it.aux, it.flags, 1, 1)) {
            return false;
        }
        if self.road_lane_too_short(edge, 0.0) {
            return false;
        }
        let (p, dir) = at(&self.graph, edge, 0.0);
        self.zones.keeps([p[0], p[2]], [dir[0] * SECOND_SPEED, dir[2] * SECOND_SPEED])
    }

    /// The list a candidate's item is gathered into: `Some(false)` the front list (tested first), `Some(true)` the back list
    /// (items of the front list leave it), `None` neither: the item bound misses both volumes.
    fn list_of(&self, ci: usize) -> Option<bool> {
        let item = self.cand_bound[ci];
        if self.zones.gather_meets(false, &item) {
            Some(false)
        } else if self.zones.gather_meets(true, &item) {
            Some(true)
        } else {
            None
        }
    }

    /// Prefab items (2.2 other lane items, 27.38): gathered from the lane polylines near the owner, their points built once per
    /// candidate rebuild and tested every second (`prefab_exists`).
    fn build_prefab(&mut self, p: [f64; 2]) {
        use crate::prefab_points as pp;
        let g = &*self.graph;
        let mut by_item: std::collections::BTreeMap<u32, Vec<u32>> = std::collections::BTreeMap::new();
        for (si, sector) in g.sectors.iter().enumerate() {
            let (x0, z0) = (f64::from(sector.x) * wts_nav::SECTOR_SIZE, f64::from(sector.z) * wts_nav::SECTOR_SIZE);
            if x0 > p[0] + SECOND_REACH || x0 + wts_nav::SECTOR_SIZE < p[0] - SECOND_REACH || z0 > p[1] + SECOND_REACH || z0 + wts_nav::SECTOR_SIZE < p[1] - SECOND_REACH {
                continue;
            }
            debug_assert!(sector.edge_count == 0 || g.edges[sector.edge_start as usize].sector == si as u32);
            for edge in sector.edge_start..sector.edge_start + sector.edge_count {
                let e = &g.edges[edge as usize];
                if e.kind != kind::PREFAB || e.flags & eflag::NOT_ROAD_LANE != 0 || e.point_count < 2 {
                    continue;
                }
                let first = g.points[e.first_point as usize];
                let unlinked = e.start_unlinked();
                if (x0 + f64::from(first[0]) - p[0]).hypot(z0 + f64::from(first[2]) - p[1]) < if unlinked { SECOND_REACH } else { REACH } {
                    by_item.entry(e.item).or_default().push(edge);
                }
            }
        }
        let idx = self.prefab_index.get_or_init(|| PrefabIndex::new(g));
        let mut set = PrefabSet::default();
        // The chains of each item seen so far (their successors are filled per cluster).
        let mut raw: std::collections::HashMap<u32, Vec<pp::PLane>> = std::collections::HashMap::new();
        for (item_id, _) in by_item {
            // 27.76 item 3: the lanes at a point come from the whole cluster (prefab items joined by linked nodes), the point itself from this item's nodes.
            let cluster = idx.cluster(item_id);
            for &c in &cluster {
                raw.entry(c).or_insert_with(|| idx.item_lanes(g, c));
            }
            let in_cluster = |e: u32| cluster.binary_search(&g.edges[e as usize].item).is_ok();
            let mut lanes: Vec<pp::PLane> = cluster.iter().flat_map(|c| raw[c].iter().cloned()).collect();
            // 27.76 item 5 (RT-X-KEEP15): successors count by owner, a part of any item of the cluster. 2.3 item 3: a successor's length is that of the part it starts.
            let head_len: Vec<(u32, f32)> = lanes.iter().map(|l| (l.edge, l.pts.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum::<f64>() as f32)).collect();
            for l in &mut lanes {
                let last = l.parts.last().map_or(l.edge, |p| p.0);
                l.succ = g
                    .successors(last)
                    .iter()
                    .filter(|&&k| link::kind(k) == link::CONTINUE && in_cluster(link::edge(k)))
                    .filter_map(|&k| head_len.iter().find(|h| h.0 == link::edge(k)).map(|h| (h.0, h.1)))
                    .collect();
            }
            let uid = g.items[item_id as usize].uid;
            let nodes3: Vec<[f64; 3]> = g.prefab_nodes_of(uid).iter().map(|n| [n.pos[0], n.pos[1], n.pos[2]]).collect();
            let node_dirs: Vec<[f64; 2]> = g.prefab_nodes_of(uid).iter().map(|n| [f64::from(n.dir[0]), f64::from(n.dir[1])]).collect();
            let nodes: Vec<[f64; 2]> = nodes3.iter().map(|n| [n[0], n[2]]).collect();
            if nodes.is_empty() {
                continue;
            }
            let points = pp::points_of(&lanes, &nodes3, &node_dirs);
            if points.is_empty() {
                continue;
            }
            let mut bound: Option<[f64; 8]> = None;
            for l in lanes.iter().filter(|l| g.edges[l.edge as usize].item == item_id) {
                let b = crate::zones::bound_of(&l.pts);
                bound = Some(bound.map_or(b, |mut u| {
                    (0..4).for_each(|a| (u[2 * a], u[2 * a + 1]) = (u[2 * a].min(b[2 * a]), u[2 * a + 1].max(b[2 * a + 1])));
                    u
                }));
            }
            let item = set.items.len();
            for l in &lanes {
                if set.lane_rules.contains_key(&l.edge) {
                    continue;
                }
                let first = l.pts[0];
                let rules = if self.density.is_some() { self.gather_at(first, self.edge_rules.get(l.edge as usize).copied().unwrap_or(0), self.edge_asked.get(l.edge as usize).copied().unwrap_or(self.road_asked)) } else { 0 };
                for &(e, _) in &l.parts {
                    set.lane_rules.insert(e, rules);
                }
                if l.parts.len() > 1 {
                    let parts: Vec<(u32, f32)> = l.parts.iter().map(|&(e, s)| (e, s as f32)).collect();
                    let total = l.pts.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum::<f64>() as f32;
                    for &(e, _) in &l.parts {
                        set.chains.insert(e, (parts.clone(), total));
                    }
                }
            }
            set.items.push(PrefabItem { graph_item: item_id, nodes, bound: item_box(g, item_id, bound.unwrap_or([0.0; 8])) });
            for pt in points {
                set.points.push((item, pt));
            }
        }
        self.prefab = set;
    }

    /// Per prefab point: [first source, second source] this second. First source: the item's bound meets a list's volume and the
    /// list's accept test passes at the point's node, which must be the item's candidate node (farthest inside remove_max of the
    /// list's owner). Second source: the node starts an unlinked lane and any zone keeps a 50 km/h vehicle there (2.2 item 5g).
    fn prefab_exists(&self) -> Vec<[u8; 2]> {
        let chosen: Vec<(Option<bool>, usize, u8)> = self.prefab.items.iter().map(|it| {
            let b = it.bound;
            let list = if self.zones.gather_meets(false, &b) { Some(false) } else if self.zones.gather_meets(true, &b) { Some(true) } else { None };
            let node = list.map_or(0, |back| {
                let z = &self.zones.z[if back { crate::zones::B_CAM } else { crate::zones::F_CAM }];
                crate::prefab_points::choose_node(&it.nodes, [z.position[0], z.position[1]], f64::from(z.remove_max))
            });
            (list, node, list.map_or(0, |back| self.zones.gather_count(back, &b)))
        }).collect();
        self.prefab.points.iter().map(|(item, pt)| {
            let (list, node, copies) = chosen[*item];
            let first = if list.is_some_and(|back| node == pt.node && self.zones.accepts_list(back, pt.pos, pt.dir)) { copies } else { 0 };
            let second = pt.unlinked && self.zones.keeps(pt.pos, [pt.dir[0] * SECOND_SPEED, pt.dir[1] * SECOND_SPEED]);
            [first, u8::from(second)]
        }).collect()
    }

    /// 5.1, 2.2 and 27.73: matches each rule's spawn points against its persistent lists: one point per road side, found at its
    /// innermost lane (slot 1), in group min(lane count, 3), only where the point exists (`point_exists`). Run when the
    /// candidates are rebuilt and every 1 s as in stock (volumes follow the heading). A point seen again (10 m, 30 degrees) keeps
    /// its slot and group, a point gone is released by moving the list's last entry into its hole, a new point goes to the tail of
    /// its group in gather order (road lanes in candidate order, then prefab points, ours). The lists are never sorted or cleared
    /// when the set changes, and the timers' tokens stay.
    fn register_points(&mut self) {
        use crate::point_list::{Entry, Op};
        self.points_clock = 1.0;
        if self.timers.is_empty() {
            return;
        }
        let exists: Vec<[u8; 2]> = (0..self.candidates.len()).map(|ci| if self.slots[self.candidates[ci] as usize].0 == 1 { [self.point_copies(ci), u8::from(self.second_point_exists(ci))] } else { [0; 2] }).collect();
        let pexists = self.prefab_exists();
        let rank = self.tree_rank.get_or_init(|| gather_ranks(&self.graph));
        let at_rank = |item: u32| rank.get(item as usize).copied().unwrap_or(u32::MAX);
        // Where each road point is (first source at its spawn spot, second source at the lane start), once per candidate.
        let road_at: Vec<[Option<([f64; 2], f64)>; 2]> = (0..self.candidates.len()).map(|ci| std::array::from_fn(|k| (exists[ci][k] > 0).then(|| self.road_place(ci, k == 1)))).collect();
        for r in 0..self.timers.len() {
            let bit = 1u32 << r;
            // Entries of the rule: (point, k lanes). Road point: candidate index; prefab point: PREFAB | point index.
            let mut keyed: Vec<(u32, (Entry, u8))> = Vec::new();
            for (ci, (&c, &mask)) in self.candidates.iter().zip(&self.cand_rules).enumerate() {
                if mask & bit != 0 {
                    for (k, n) in exists[ci].iter().copied().enumerate() {
                        let Some((pos, heading)) = road_at[ci][k] else { continue };
                        for _ in 0..n {
                            let src = if k == 1 { SECOND } else { 0 };
                            keyed.push((at_rank(self.graph.edges[c as usize].item), (Entry { key: ci as u32 | src, pos, heading, src }, self.slots[c as usize].1.clamp(1, 8))));
                        }
                    }
                }
            }
            for (pi, (_, pt)) in self.prefab.points.iter().enumerate() {
                let k = pt.lanes.iter().filter(|l| self.prefab.lane_rules.get(&l.0).is_some_and(|m| m & bit != 0)).count();
                if k > 0 {
                    for (v, n) in pexists[pi].iter().copied().enumerate() {
                        for _ in 0..n {
                            let key = PREFAB | (pi as u32) << 1 | v as u32;
                            keyed.push((at_rank(self.prefab.items[self.prefab.points[pi].0].graph_item), (Entry { key, pos: pt.pos, heading: f64::from(pt.dir[0]).atan2(f64::from(pt.dir[1])), src: PREFAB | v as u32 }, k.min(8) as u8)));
                        }
                    }
                }
            }
            // 27.75 item 8: new points are appended in the gather tree's walk order (stable within one item).
            keyed.sort_by_key(|e| e.0);
            let entries: Vec<(Entry, u8)> = keyed.into_iter().map(|e| e.1).collect();
            for op in self.rule_lists[r].update(&entries) {
                match op {
                    Op::Remove { group, index } => self.timers[r].remove_point(group, index),
                    Op::Add { k } => {
                        self.timers[r].add_point(k);
                    }
                }
            }
            for g in 0..3 {
                self.rule_points[r][g] = self.rule_lists[r].keys(g + 1);
            }
        }
    }

    /// Where a road point stands and which way it faces (the match of 27.73 item 1): its spawn spot, or the lane start for the second source.
    fn road_place(&self, ci: usize, second: bool) -> ([f64; 2], f64) {
        let edge = self.candidates[ci];
        let spot = if second { 0.0 } else { self.spawn_spot(edge, self.list_of(ci) == Some(true)) };
        let (p, dir) = at(&self.graph, edge, spot);
        ([p[0], p[2]], f64::from(dir[0]).atan2(f64::from(dir[2])))
    }

    /// Places a vehicle on `edge` at a random spot when the zones accept it and
    /// no vehicle is within 25 m (ours); `truck` restricts the pool slot's type.
    fn try_spawn_at(&mut self, player: &Player, edge: u32, truck: Option<bool>, rule: Option<(usize, &str)>) -> bool {
        let s = self.draw_spot(edge);
        self.try_spawn_at_s(player, edge, Some(s), truck, rule) == Spawn::Created
    }

    /// The occupants of lane `edge` for the free-space queries (6.6): every live vehicle on it, along-lane position,
    /// extents, speed and standstill margin. A lane run backward is not modelled (ours: none do).
    /// Spec 6.6 query rule: with nothing ahead on the lane within range, the search goes on through the lane's only next lane (positions
    /// shifted by this lane's length). Without it a vehicle appears a few meters behind one that just left this lane (seen in the app: a car
    /// created 4.4 m before the lane end, 1.9 m inside the rear of a vehicle 0.3 m into the next lane). Behind (the only previous lane) stays open.
    fn occupants_through_next(&self, edge: u32, length: f32, s: f32, front: f32, back: f32, occ: &mut Vec<crate::spawn_check::Occupant>, tmp: &mut Vec<crate::spawn_check::Occupant>) {
        self.occupants_next(edge, length, s, front, back, occ, tmp);
        self.occupants_behind(edge, length, s, front, back, occ, tmp);
    }

    /// 6.6 ahead: the only next lane of `edge`, its occupants after `length`.
    fn occupants_next(&self, edge: u32, length: f32, s: f32, front: f32, back: f32, occ: &mut Vec<crate::spawn_check::Occupant>, tmp: &mut Vec<crate::spawn_check::Occupant>) {
        // Only lane-to-lane continue links are next lanes (the lane-change neighbors are not).
        let mut nexts = self.graph.successors(edge).iter().filter(|&&l| link::kind(l) == link::CONTINUE);
        if let (Some(&n), None) = (nexts.next(), nexts.next()) {
            self.occupants_into(link::edge(n), tmp);
            crate::spawn_check::add_next_lane(occ, tmp, length, s, front, back);
        }
    }

    /// 6.6 behind (22.12 item 5).
    fn occupants_behind(&self, edge: u32, length: f32, s: f32, front: f32, back: f32, occ: &mut Vec<crate::spawn_check::Occupant>, tmp: &mut Vec<crate::spawn_check::Occupant>) {
        // Behind, the same rule mirrored (6.6 "exactly one previous lane (behind), starts at its length"): the only previous
        // lane, then its only previous lane, while nothing is found behind and range is left (22.12 item 5).
        let range = front + back + crate::spawn_check::QUERY_EXTRA;
        let (mut lane, mut shift) = (edge, 0.0f32);
        for _ in 0..8 {
            let list = &self.prev[self.prev_at[lane as usize] as usize..self.prev_at[lane as usize + 1] as usize];
            let [p] = list else { break };
            let plen = self.graph.edges[*p as usize].length;
            shift += plen;
            // The nearest point of `p` is its far end, `shift - plen` behind this lane's start; the query point is min(length, s + front).
            if shift - plen + length.min(s + front) > range {
                break;
            }
            self.occupants_into(*p, tmp);
            crate::spawn_check::add_prev_lane(occ, tmp, shift, length, s, front, back);
            lane = *p;
        }
    }

    /// 6.6 follow flag (27.59 item 2): vehicles waiting in the group rules around the lane count as occupants, though they stand on
    /// no lane of this spawn query. Ours has no rule queue object; its stand-in is the set of standing vehicles held at a red or a
    /// right-of-way slot (STUB, inferred: the queue rule and its offset key are the spec's, the group is ours). Ahead: (1) the other
    /// lanes that continue into this lane's only next lane, at distance (lane end - s) + max(distance to their end - the waiting
    /// vehicle's front, 0); (2) a prefab lane with nothing found yet and a start shared with sibling lanes: the vehicles waiting
    /// on its previous lane (the sibling start rule). Behind: when the lane has several previous lanes (the plain walk back stops at
    /// a merge) the vehicles waiting on all of them, at their own distance back from the lane start. Within range of the point.
    ///
    /// OFF (27.88 item 5, RT-QUEUE-MEMBERS): the stock queue is the participant list of a mode-2 junction conflict object; which vehicles are
    /// members is unread, so this queue set adds no occupants. `QUEUE_SET_READ` stays false until the member writer is read.
    fn occupants_waiting(&self, first: u32, last: u32, length: f32, s: f32, front: f32, back: f32, occ: &mut Vec<crate::spawn_check::Occupant>) {
        if !QUEUE_SET_READ {
            return;
        }
        let waiting = |lane: u32, out: &mut Vec<crate::spawn_check::Occupant>| {
            let len = self.graph.edges[lane as usize].length;
            out.extend(self.cars.iter().enumerate().filter(|(_, c)| c.alive && c.edge == lane && c.speed < 0.5 && (c.held || c.row_only > 0.0)).map(|(i, c)| {
                let k = &self.kinds[i];
                crate::spawn_check::Occupant { pos: len - c.s - k.front, front: k.front, back: k.back, speed: c.speed, margin: k.safe_distance }
            }));
        };
        let mut queue: Vec<crate::spawn_check::Occupant> = Vec::new();
        let mut nexts = self.graph.successors(last).iter().filter(|&&l| link::kind(l) == link::CONTINUE);
        if let (Some(&n), None) = (nexts.next(), nexts.next()) {
            let n = link::edge(n);
            for &sib in &self.prev[self.prev_at[n as usize] as usize..self.prev_at[n as usize + 1] as usize] {
                if sib != last {
                    waiting(sib, &mut queue);
                }
            }
        }
        if queue.is_empty() && crate::spawn_check::nearest_ahead(occ, (s - back).max(0.0), front + back + crate::spawn_check::QUERY_EXTRA).is_none() && self.graph.edges[first as usize].kind == kind::PREFAB {
            let list = &self.prev[self.prev_at[first as usize] as usize..self.prev_at[first as usize + 1] as usize];
            if let [p] = list {
                let siblings = self.graph.successors(*p).iter().filter(|&&l| link::kind(l) == link::CONTINUE).count();
                if siblings > 1 {
                    waiting(*p, &mut queue);
                }
            }
        }
        crate::spawn_check::add_waiting(occ, &queue, length, s, front, back);
        // Behind (states 3 to 5): the vehicles waiting at the rule the lane starts from. The plain walk back stops at a merge (two or more
        // previous lanes); the queue of the group does not.
        let list = &self.prev[self.prev_at[first as usize] as usize..self.prev_at[first as usize + 1] as usize];
        if list.len() > 1 {
            for &p in list {
                let mut at_p = Vec::new();
                waiting(p, &mut at_p);
                // `waiting` keys by distance to the lane end; behind the point the origin is that far back from the lane start.
                occ.extend(at_p.iter().map(|o| crate::spawn_check::Occupant { pos: -(o.pos + o.front), ..*o }));
            }
        }
    }

    /// Replaces `out` with the occupants of `edge` (the buffer is reused, so the spawn path does not allocate).
    fn occupants_into(&self, edge: u32, out: &mut Vec<crate::spawn_check::Occupant>) {
        out.clear();
        out.extend(self.cars.iter().enumerate().filter(|(_, c)| c.alive && c.edge == edge).map(|(i, c)| crate::spawn_check::Occupant { pos: c.s, front: self.kinds[i].front, back: self.kinds[i].back, speed: c.speed, margin: self.kinds[i].safe_distance }));
    }

    /// One spawn attempt at lane spot `s` (6.5): too far and no free space are the retry class, the rest plain failures.
    fn try_spawn_at_s(&mut self, player: &Player, edge: u32, s: Option<f32>, truck: Option<bool>, rule: Option<(usize, &str)>) -> Spawn {
        {
            // 27.56: a lane of chained curves is one lane: `edge` is its first curve and `s` runs along the whole lane.
            let chain = self.spawn_chain.take();
            let asked = edge;
            let length = chain.as_ref().map_or_else(|| self.graph.edges[edge as usize].length, |c| c.1);
            let s = s.unwrap_or(2.0).clamp(0.0, length);
            // The stock vehicle choice at this spot (3.6); no passing vehicle, no spawn.
            let mut pick = u32::MAX;
            if let (Some((r, tags)), Some(mix)) = (rule, self.mix.clone()) {
                let Some(t) = self.rule_mix[r] else { return Spawn::Fail };
                let country = self.graph.edges[edge as usize].country;
                let ctx = crate::mix::Ctx { country, country_name: mix.countries.get(&country).map_or("", |s| s.as_str()), city: None, minute: (self.hour * 60.0) as u16, area_tags: &[], ..Default::default() };
                let (a, b, c) = (unit(self.random()), unit(self.random()), unit(self.random()));
                let Some(p) = mix.pick(t, tags, &ctx, a, b, c) else { return Spawn::Fail };
                pick = p.vehicle;
            }
            // A free pool slot, starting from a random one so the models mix.
            let start = self.random() as usize % self.kinds.len();
            let class_free = self.class_free.is_some();
            let Some(slot) = (0..self.kinds.len()).map(|k| (start + k) % self.kinds.len()).find(|&k| !self.cars[k].alive && (class_free || truck.is_none_or(|t| self.kinds[k].truck == t))) else { return Spawn::Fail };
            if let (Some(t), Some(templates)) = (truck, &self.class_free) {
                // The slot takes the birth's class: a template of that class, rotating with the slot.
                let list = &templates[usize::from(t)];
                if self.kinds[slot].truck != t && !list.is_empty() {
                    self.kinds[slot] = list[slot % list.len()];
                }
            }
            let kind = self.kinds[slot];
            // 6.5 step 7, free space (6.6): the origin moves along the lane to fit between follower and leader.
            let k_safety = unit(self.random());
            let (mut occ, mut tmp) = (std::mem::take(&mut self.occ_buf), std::mem::take(&mut self.occ_tmp));
            if let Some((parts, _)) = &chain {
                for &(pe, start) in parts {
                    self.occupants_into(pe, &mut tmp);
                    occ.extend(tmp.iter().map(|o| crate::spawn_check::Occupant { pos: o.pos + start, ..*o }));
                }
                self.occupants_next(parts[parts.len() - 1].0, length, s, kind.front, kind.back, &mut occ, &mut tmp);
                self.occupants_behind(edge, length, s, kind.front, kind.back, &mut occ, &mut tmp);
                self.occupants_waiting(edge, parts[parts.len() - 1].0, length, s, kind.front, kind.back, &mut occ);
            } else {
                self.occupants_into(edge, &mut occ);
                self.occupants_through_next(edge, length, s, kind.front, kind.back, &mut occ, &mut tmp);
                self.occupants_waiting(edge, edge, length, s, kind.front, kind.back, &mut occ);
            }
            let space = crate::spawn_check::free_space(length, s, kind.front, kind.back, k_safety, kind.safe_distance, true, &occ);
            let ahead = space.and_then(|s| crate::spawn_check::nearest_ahead(&occ, s, kind.front + kind.back + crate::spawn_check::QUERY_EXTRA)).map(|o| o.speed);
            (self.occ_buf, self.occ_tmp) = (occ, tmp);
            let Some(s) = space else { return Spawn::Retry };
            // The origin along the lane sits on one of its curves.
            let (edge, s) = chain.as_ref().map_or((edge, s), |(parts, _)| parts.iter().rev().find(|p| p.1 <= s).map_or((edge, s), |&(pe, start)| (pe, s - start)));
            let (position, forward) = at(&self.graph, edge, s);
            let to_player = (position[0] - player.position[0]).hypot(position[2] - player.position[2]);
            let seed = self.random() | 1;
            let ch = Character::new(unit(self.random()), unit(self.random()), kind.trailer);
            let class_lane = self.lane_limits(edge, kind.truck);
            let lanes = class_lane.unwrap_or(NO_LIMITS);
            // 6.5 step 8, lanes behind (traffic-complete 6.7): v0 = the lane speed for this vehicle at the clamped origin, else
            // max_speed on a lane without a speed class.
            let spawn_type = rule.and_then(|(r, _)| self.type_names.get(usize::from(self.rule_types[r])).cloned());
            let rule0 = self.posted_lookup(edge, s, spawn_type.as_deref());
            let v0 = if class_lane.is_some() { lane_speed(&lanes, rule0, kind.max_speed, ch.p) } else { kind.max_speed };
            if !lanes_behind_ok(&self.graph, &self.prev_at, &self.prev, edge, s, v0) {
                return Spawn::Fail;
            }
            // 6.5 step 9, path ahead (6.8): not built; the border test waits on C-P2-8. Step 10, danger rules (6.9).
            if danger_on_path(&self.graph, edge, s - kind.back, s + kind.front) || self.conflict_danger(edge, s - kind.back, s + kind.front) {
                return Spawn::Fail;
            }
            // Stock starts at the lane speed (spec 3.7); ours until spawning is stock: never
            // faster than braking at 2.5 m/s2 stops it 15 m short of the player or of the
            // nearest vehicle (it may stand at the end of a queue on this lane).
            let ls = lane_speed(&lanes, rule0, kind.max_speed, ch.p);
            let nearest = self.cars.iter().filter(|c| c.alive).map(|c| (c.position[0] - position[0]).hypot(c.position[2] - position[2])).fold(to_player, f64::min);
            let speed = ls.min((2.0 * SPAWN_BRAKE * (nearest as f32 - 15.0).max(0.0)).sqrt());
            // 6.5 step 11, too far: the retry class at the clamped origin. A rule's spawn point is gathered and accepted when the
            // points are built (`point_exists`); here stock runs the keep test 10.3 on the vehicle, moving at its start speed (27.36
            // item 5c). Spawns without a rule (legacy random spots) keep the spawn accept.
            let kept = self.fill_active || if rule.is_some() { self.zones.keeps([position[0], position[2]], [forward[0] * speed, forward[2] * speed]) } else { self.zones.accepts([position[0], position[2]], [forward[0], forward[2]]) };
            if !kept {
                return Spawn::Retry;
            }
            // 6.5 steps 12 and 13 (traffic-complete 6.10): a world rule within its radius of the origin (3D) refuses. No convoy object
            // (ours has no special-transport job), so the convoy test passes with no distance check.
            if self.world_rules.iter().any(|(k, p)| crate::attempt::world_rule_radius(k).is_some_and(|r| (0..3).map(|j| (p[j] - position[j]).powi(2)).sum::<f64>() < f64::from(r * r))) {
                return Spawn::Fail;
            }
            let e = &self.graph.edges[edge as usize];
            let kph = if self.kinds[slot].truck && e.truck_kph > 0 { e.truck_kph } else { e.speed_kph };
            let limit = if kph > 0 { f32::from(kph) / 3.6 } else { 13.9 };
            // Start acceleration -0.3 x deceleration_limit: it starts gently braking (spec 3.7).
            let a = -0.3 * kind.drive.deceleration_limit;
            // 8 step 3: the vehicle ahead on the lane caps the start speed at 0.9 x its speed; above max_speed it is cut.
            let ahead_speed = ahead.as_slice();
            let (speed, a) = crate::spawn_check::start_state(speed, a, kind.max_speed, None, ahead_speed);
            // Random lateral target lerp(-0.6, 1.4, u)(1 - s) and its first timer (u' + 1 + s) x 20 s (spec 14); the applied
            // offset starts at 0 and eases toward it (18.14.2). displacement_limit 0 turns it off, above 0 clamps it.
            let (lat_target, lat_timer) = crate::lateral::lateral_start(unit(self.random()), unit(self.random()), ch.s, kind.displacement_limit);
            self.cars[slot] = Car { alive: true, posted: rule0, edge, s, speed, rng: seed, route_seed: seed, limit, lanes, lanes_edge: edge, ch, a, position, forward, lat_target, lat_timer, held_t: crate::lane_change::held_full(ch.p), vtype: rule.map_or(u16::MAX, |r| self.rule_types[r.0]), pick, ..NO_CAR };
            if self.kinds[slot].drag_len > 0.0 {
                let (p0, d0) = at(&self.graph, edge, s);
                self.cars[slot].steer_state = Some(crate::steer::Steer::seed(p0, d0, self.kinds[slot].front_axle));
            }
            if let Some((r, _)) = rule {
                self.type_spawns[usize::from(self.rule_types[r])].1 += 1;
                if let Some(v) = self.vehicle_spawns.get_mut(pick as usize) {
                    *v += 1;
                }
            }
            self.stats.spawned += 1;
            if self.birth_trace {
                let e = &self.graph.edges[edge as usize];
                let (p, q) = self.slots[edge as usize];
                let rule_point = rule.map_or_else(|| "none".to_string(), |(r, _)| r.to_string());
                let class = if kind.truck { "truck" } else { "car" };
                let line = format!("birth t {:.1}: edge {edge} item {} P{p}/Q{q} len {:.1} s {s:.1} rule {rule_point} at {:.1},{:.1} v {speed:.1} class {class} asked {}", self.time, e.item, e.length, position[0], position[2], self.graph.edges[asked as usize].item);
                println!("{line}");
                #[cfg(test)]
                self.birth_log.push(line);
            }
        }
        Spawn::Created

    }

    /// The class test of 6.11a for the route score, from the density-rule proxy (no access mask in our lane data, see docs/traffic.md):
    /// a lane that no density rule names is not refused here (the spawn path already used the strict form).
    fn route_class_ok(&self, vtype: u16, e: u32) -> bool {
        // A road lane: its access word (edge_asked, 6.11a item 1, 27.40). Other lanes, and a sim without density rules, keep the rule-list proxy.
        // A prefab curve: its own access rule's word (edge_curve, 27.30 item 5); a curve with none admits every type.
        let word = self.graph.edges.get(e as usize).filter(|x| x.kind == kind::ROAD && x.lane_type != u16::MAX).and_then(|_| self.edge_asked.get(e as usize).copied()).or_else(|| self.edge_curve.get(e as usize).copied().flatten());
        let r = word.unwrap_or_else(|| self.edge_rules.get(e as usize).copied().unwrap_or(0));
        vtype == u16::MAX || (r == 0 && word.is_none()) || self.type_masks.get(usize::from(vtype)).is_none_or(|m| r & m != 0)
    }

    /// Fills a vehicle's planned path (traffic-complete 6.11): at each lane end the highest-scoring next lane (`route::score`), and
    /// when the own lane has no path within 250 m but a sibling lane has, that sibling as the forced-change target.
    fn plan(&mut self, i: usize) {
        let graph = self.graph.clone();
        let g = &*graph;
        let car = self.cars[i];
        let class_ok = |e: u32| self.route_class_ok(car.vtype, e);
        let occupants = |e: u32| self.cars.iter().filter(|c| c.alive && c.edge == e).count() as u32;
        let ctx = crate::route::Ctx { g, chains: &self.chains, seed: car.route_seed, class_ok: &class_ok, occupants: &occupants };
        let (mut no_path, mut sib_found) = (false, false);
        let mut path = car.path;
        let (mut len, mut dead) = (car.path_len as usize, car.dead_end);
        let mut cands = [0u32; 16];
        let mut scratch = [0u32; 16];
        while len < PATH && !dead {
            let last = if len == 0 { car.edge } else { path[len - 1] };
            let mut n = 0;
            for &v in g.successors(last) {
                if link::kind(v) == link::CONTINUE && drivable(g, link::edge(v)) && n < cands.len() {
                    cands[n] = link::edge(v);
                    n += 1;
                }
            }
            match crate::route::choose(&ctx, &cands[..n], car.edge, &mut scratch) {
                Some(next) => {
                    path[len] = next;
                    len += 1;
                }
                None => dead = true,
            }
        }
        // 27.15: the record is written by the route-list upkeep from the TAIL lane of the planned list (the lane where the look-ahead
        // runs out), kept while that lane is still ahead of or under the vehicle, and searched again only when the record is empty and the
        // tail is a different lane. `src` is the record's tail while one is held, else the last tail searched.
        let (mut sib, mut sib_forced, mut src) = (car.route_sib, car.route_forced, car.sib_for);
        let end_of = |e: u32| self.chains.last(e);
        let in_list = |e: u32| e == end_of(car.edge) || path[..len].iter().any(|&p| end_of(p) == e);
        if sib != NONE && (!in_list(src) || sib == end_of(car.edge)) {
            // its lane was dropped from the list (passed), or the vehicle is in the record lane now
            (sib, sib_forced) = (NONE, false);
            if !in_list(src) {
                src = NONE;
            }
        }
        // 27.19: a road lane is its whole chain: lengths and the tail are counted per chain, the tail is the chain's last piece (its end node and
        // successors are the chain's). 27.15 item 1: the look-ahead is 500 m longer while the lane's urban bit is clear (declared v0 divergence kept).
        let look_ahead = RECORD_LOOKAHEAD + if self.lane_urban(car.edge) { 0.0 } else { RECORD_RURAL_EXTRA };
        let own_last = end_of(car.edge);
        let mut tail = own_last;
        let mut ahead = self.chains.total(car.edge) - self.chains.offset(car.edge) - car.s;
        for &e in &path[..len] {
            let l = end_of(e);
            if l == tail {
                continue;
            }
            if ahead >= look_ahead {
                break;
            }
            tail = l;
            ahead += self.chains.total(e) - self.chains.offset(e);
        }
        if sib == NONE && src != tail {
            src = tail;
            // 27.3: a road lane of a road with two or more lanes searches over its siblings (right, then left) against the shared best.
            let q = self.slots[tail as usize].1;
            if g.edges[tail as usize].kind == kind::ROAD && q >= 2 {
                let (mut sibs, mut n) = ([0u32; 8], 0);
                for dir in [1, -1] {
                    let mut cur = tail;
                    while n < sibs.len() {
                        let Some((crate::lane_change::Found::Same(_), next)) = self.roads.neighbor(cur, dir) else { break };
                        (cur, sibs[n], n) = (next, next, n + 1);
                    }
                }
                if let Some(r) = crate::route::extend(&ctx, tail, &sibs[..n]) {
                    // forced (the own path is empty) only means a sibling-only step on the vehicle's own lane
                    let forced = r.forced && tail == own_last;
                    (sib, sib_forced, sib_found, no_path) = (r.target, forced, true, forced);
                }
            }
        }
        self.stats.route_no_path += u64::from(no_path);
        self.stats.route_sibling += u64::from(sib_found);
        let c = &mut self.cars[i];
        c.sib_for = src;
        c.route_sib = sib;
        c.route_forced = sib_forced;
        c.path = path;
        c.path_len = len as u8;
        c.dead_end = dead;
    }

    /// Advances every vehicle by `dt` seconds and writes the pool's poses.
    pub fn step(&mut self, dt: f32, player: &Player, out: &mut [Pose; MAX_VEHICLES]) {
        wts_trace::zone!("traffic step");
        self.zone_clock -= dt;
        if self.zone_clock <= 0.0 {
            self.zone_clock += ZONE_CYCLE;
            self.calm.tick(ZONE_CYCLE);
            let truck = ([player.position[0], player.position[2]], player.parts[0].forward);
            self.zones.update(self.camera.unwrap_or(truck), truck, ZONE_CYCLE);
        }
        // traffic-complete 6.3: every frame the cache polls its loading entries and ages the ready ones (6.2).
        self.prepared.frame_resident(dt);
        self.refresh_candidates(player);
        self.points_clock -= dt;
        if self.points_clock <= 0.0 {
            self.register_points();
        }
        self.spawn(player, dt);
        let signals = self.signals.clone();
        let conflicts = if self.row { self.conflicts.clone() } else { None };
        let graph = self.graph.clone();
        let g = &*graph;
        let (mut at_red, mut alive, mut row_holding, mut max_row_wait) = (0u32, 0u32, 0u32, 0.0f32);
        let parts = &player.parts[..player.count as usize];
        self.player_still = if player.speed.abs() < 0.3 { self.player_still + dt } else { 0.0 };
        let parked = self.player_still >= PARKED;
        let mut queued = 0u32;
        for i in 0..MAX_VEHICLES {
            if !self.cars[i].alive {
                continue;
            }
            self.plan(i);
            if self.lane_changes {
                self.lane_change_tick(i, dt);
            }
            let car = self.cars[i];
            let kind_i = self.kinds[i];
            let e = &g.edges[car.edge as usize];
            let kph = if kind_i.truck && e.truck_kph > 0 { e.truck_kph } else { e.speed_kph };
            let limit = if kph > 0 { f32::from(kph) / 3.6 } else { car.limit };
            let reach = (car.speed * 8.0).max(60.0);
            // Looked up once per lane: the class name is parsed in the lookup.
            let lanes = if car.lanes_edge == car.edge { car.lanes } else { self.lane_limits(car.edge, kind_i.truck).unwrap_or(car.lanes) };
            let ls = lane_speed(&lanes, car.posted, kind_i.max_speed, car.ch.p);

            // ---- what is ahead on the path
            // (gap from the front bumper to the obstacle's rear clearance line, its speed and acceleration)
            let mut holds_red = false;
            let mut by_player = false;
            let mut stop_ahead = false;
            let mut obstacles = [(f32::INFINITY, 0.0f32, 0.0f32, 0u8); 4];
            let consider = |gap: f32, speed: f32, accel: f32, what: u8, obstacles: &mut [(f32, f32, f32, u8); 4]| {
                // Keep the four nearest; the acceleration is taken over all of them below.
                let mut entry = (gap, speed, accel, what);
                for o in obstacles.iter_mut() {
                    if entry.0 < o.0 {
                        std::mem::swap(o, &mut entry);
                    }
                }
            };
            // The lane ahead as points (bends, the player in the way, where it runs straight).
            let path = car.path;
            let path_len = car.path_len as usize;
            let mut taken = 0usize;
            let mut next = |_: &Graph, _: u32| {
                taken += 1;
                (taken <= path_len).then(|| path[taken - 1])
            };
            let n = g.ahead(car.edge, car.s, reach, &mut next, &mut self.ahead);
            let pts = &self.ahead[..n];
            let body = kind_i.front + kind_i.back;
            // The lane it came from, the one it is on and the planned ones, in driving order.
            let mut chain = [NONE; PATH + 2];
            chain[0] = car.prev_edge;
            chain[1] = car.edge;
            chain[2..2 + path_len].copy_from_slice(&path[..path_len]);
            let mut young_hit = false;
            let mut start = -car.s;
            let mut prev_edge = NONE;
            // Where the lanes of the prefab being crossed start, nearest first: stop points to choose from.
            let mut run = [0.0f32; PATH + 1];
            let mut run_len = 0usize;
            for k in 0..=car.path_len as usize {
                let edge = if k == 0 { car.edge } else { car.path[k - 1] };
                let ed = &g.edges[edge as usize];
                if start > reach {
                    break;
                }
                for (j, other) in self.cars.iter().enumerate() {
                    if !other.alive || j == i {
                        continue;
                    }
                    let kj = self.kinds[j];
                    if other.edge == edge {
                        let d = start + other.s;
                        if d > 0.0 || (d == 0.0 && j < i) {
                            let gap = d - kj.back - kind_i.front;
                            // traffic-complete 9.3: a vehicle younger than 0.5 s that touches another vehicle is removed (step 2); an older
                            // one touching a young one ignores the contact (step 3); only two vehicles of 0.5 s or more count as an overlap.
                            let contact = if gap < 0.0 { crate::life::collision(self.cars[i].age, true, other.age, false) } else { crate::life::Collision::Physics };
                            if contact == crate::life::Collision::LeaveLaneAndKill {
                                young_hit = true;
                            }
                            if contact == crate::life::Collision::Physics {
                                self.stats.min_gap = self.stats.min_gap.min(gap);
                            }
                            if gap < 0.0 && contact == crate::life::Collision::Physics && self.overlap_log.len() < 12 {
                                let (a, b) = (&self.cars[i], other);
                                { let l = format!("t {:.1} gap {:.2} m: follower slot {i} edge {} k {k} s {:.1} v {:.2} a {:.2} age {:.1} held {} queued {} prev_edge {} len {:.1} | leader slot {j} edge {} s {:.1} v {:.2} a {:.2} age {:.1} held {} queued {} prev_edge {} | pos {:.1},{:.1}", self.time, gap, a.edge, a.s, a.speed, a.a, a.age, a.held, a.queued, a.prev_edge, g.edges[a.edge as usize].length, b.edge, b.s, b.speed, b.a, b.age, b.held, b.queued, b.prev_edge, a.position[0], a.position[2]); println!("traffic overlap: {l}"); self.overlap_log.push(l); }
                            }
                            consider(gap - kj.safe_distance, other.speed, other.a, CAR + j as u8, &mut obstacles);
                        }
                    } else if k > 0 && other.path_len > 0 && other.path[0] == edge && other.edge != prev_edge
                        // HOLD-68: ours (not stock): a standing vehicle does not follow one the junction arbitration holds back for it (22.13); each would wait for the other.
                        && !(car.speed < 0.5 && conflicts.as_deref().is_some_and(|m| wait_room(m, g, &rider(g, &self.kinds, j, other), [rider(g, &self.kinds, i, &car)].into_iter(), (other.speed * 8.0).max(60.0)).is_some())) {
                        // Merging into a lane of this path from another lane: whoever is nearer goes first (ours; stock lets the object decide).
                        let theirs = g.edges[other.edge as usize].length - other.s;
                        if theirs < start || (theirs == start && j < i) {
                            consider(start - theirs - kj.back - kind_i.front - kj.safe_distance, other.speed, other.a, CAR + j as u8, &mut obstacles);
                        }
                    }
                }
                let same_prefab = prev_edge != NONE && ed.kind == kind::PREFAB && {
                    let p = &g.edges[prev_edge as usize];
                    p.item == ed.item && p.kind == kind::PREFAB
                };
                if !same_prefab {
                    run_len = 0;
                }
                run[run_len] = start;
                run_len += 1;
                if k > 0 {
                    let from_same = same_prefab && g.edges[prev_edge as usize].semaphore == ed.semaphore;
                    if ed.kind == kind::PREFAB && ed.semaphore >= 0 && !from_same
                        && let Some(sig) = signals.find(g.items[ed.item as usize].uid, ed.semaphore) {
                            // The stop point is where the guarded lane starts. Where the lane bends
                            // just before it (a lane that fans out inside the junction), the vehicle
                            // stops one lane piece earlier, at the last start it can stand straight
                            // behind. A vehicle already past that point has entered the junction
                            // and drives on.
                            let mut at_stop = start;
                            let mut entered = false;
                            for (nth, &b) in run[..run_len].iter().rev().enumerate() {
                                if nth > 0 && b - kind_i.front - STOP_MARGIN < -1.5 {
                                    entered = true;
                                    break;
                                }
                                at_stop = b;
                                // Lane `k - nth` of the path starts at `b`; the lanes before it end there.
                                if straight_end(g, &chain[..k + 1 - nth], body + STOP_MARGIN) {
                                    break;
                                }
                            }
                            let room = at_stop - kind_i.front - STOP_MARGIN;
                            // Yellow blocks like red: no "can I stop" test; the stock braking
                            // decides, and a vehicle too close overruns (spec 11).
                            let stop = !entered && signals.blocks(sig, self.time);
                            if stop {
                                consider(room, 0.0, 0.0, 2, &mut obstacles);
                            }
                        }
                    if ed.traffic_rule == self.stop_rule && self.stop_rule != u16::MAX && car.stop_served != edge {
                        consider(start - kind_i.front - STOP_MARGIN, 0.0, 0.0, 3, &mut obstacles);
                        stop_ahead = start - kind_i.front < 3.0;
                        if stop_ahead && car.speed < self.stop_speed {
                            self.cars[i].stop_wait += dt;
                            if self.cars[i].stop_wait >= self.stop_time {
                                self.cars[i].stop_served = edge;
                                self.cars[i].stop_wait = 0.0;
                                self.stats.stop_rules_served += 1;
                            }
                        }
                    }
                }
                start += ed.length;
                prev_edge = edge;
            }
            if young_hit {
                self.cars[i].kill = true;
            }
            // traffic-complete 9.5a items 3 and 4 [code]: a lane with no next lane is no obstacle; the vehicle drives on and is removed at the end.
            // Right of way at junction slots (traffic-complete 22): hold before the slot of a conflict object this
            // vehicle loses to another vehicle crossing it.
            let mut row_mode = None;
            let mut row_other = None;
            if let Some(map) = conflicts.as_deref() {
                wts_trace::zone!("traffic right of way");
                let me = rider(g, &self.kinds, i, &car);
                let others = self.cars.iter().enumerate().filter(|(j, c)| c.alive && *j != i).map(|(j, c)| rider(g, &self.kinds, j, c));
                if let Some(w) = wait_room(map, g, &me, others, reach) {
                    consider(w.room - STOP_MARGIN, 0.0, 0.0, 6, &mut obstacles);
                    row_mode = Some(w.mode);
                    row_other = Some((w.other, w.room));
                }
            }

            // ---- bends, and the player in the way
            let mut plan = Plan::new(ls, car.speed, &car.ch, kind_i.drive.deceleration_limit);
            let mu = grip(&Env::DAY, false, kind_i.trailer);
            self.posted_requests(&car, &kind_i, &mut plan);
            for w in pts.windows(3) {
                let a = [(w[1].position[0] - w[0].position[0]) as f32, (w[1].position[2] - w[0].position[2]) as f32];
                let b = [(w[2].position[0] - w[1].position[0]) as f32, (w[2].position[2] - w[1].position[2]) as f32];
                let (la, lb) = (a[0].hypot(a[1]), b[0].hypot(b[1]));
                if la < 0.5 || lb < 0.5 {
                    continue;
                }
                let turn = ((a[0] * b[1] - a[1] * b[0]) / (la * lb)).clamp(-1.0, 1.0).asin().abs();
                let curvature = turn / (0.5 * (la + lb));
                if curvature > 1e-4 {
                    // The bend speed sqrt(mu g / kappa) x lerp(1.1, 0.9, s), requested at the
                    // point (spec 5.3; our lane points stand for the stock start, apex and end).
                    plan.req(curve_speed(mu, curvature, &car.ch), w[1].distance - kind_i.front);
                }
            }
            // The player's tractor and trailer: rectangles that block the lane where its
            // centre line passes closer than this vehicle's half width plus some room.
            for part in parts {
                let away = (part.position[0] - car.position[0]).hypot(part.position[2] - car.position[2]) as f32;
                if away > reach + part.front.max(part.back) + 5.0 {
                    continue;
                }
                if let Some(along) = player_along(part, pts, kind_i, away) {
                    let gap = along - kind_i.front;
                    let with = player.speed * (part.forward[0] * car.forward[0] + part.forward[1] * car.forward[2]);
                    consider(gap, with.max(0.0), 0.0, 5, &mut obstacles);
                    if parked {
                        self.stats.min_player_gap = self.stats.min_player_gap.min(gap);
                    }
                }
            }

            // ---- speed
            // Every obstacle goes through the stock following rule (spec 6): vehicles and the
            // player with their speed, lights, stop rules and lane ends as standing leaders.
            let mut nearest = (f32::INFINITY, 0u8);
            let v_free = self.preferred_speed(&car, &kind_i, &lanes); // 27.84 item 1: Vpref, not the lane band
            let mut nearest_held = false;
            for &(gap, speed, accel, what) in &obstacles {
                if what == 0 {
                    continue;
                }
                let o = follow(&mut plan, &car.ch, car.a, &Lead { gap, v: speed, a: accel }, 0.0, 0.0);
                if gap < nearest.0 {
                    nearest = (gap, what);
                    nearest_held = o.held_up;
                }
            }
            self.held_update(i, nearest, nearest_held, plan.ts, v_free, dt);
            if let Some(map) = conflicts.as_deref() {
                let theirs = row_other.map(|(o, room)| { let b = &self.cars[o]; (o, room, b.position, b.edge, b.s, b.speed, b.held, b.queued, b.row_only, b.age, b.lead) });
                let c = &mut self.cars[i];
                c.row_wait = if row_mode.is_some() && car.speed < 0.5 { c.row_wait + dt } else { 0.0 };
                c.row_only = junction_hold_time(c.row_only, row_mode.is_some(), nearest.1, car.speed, dt);
                c.lead = (nearest.1, nearest.0);
                if c.row_only > 3.0 && c.row_only - dt <= 3.0 && self.row_trace {
                    if let Some((o, room, bp, be, bs, bv, bh, bq, br, ba, bl)) = theirs {
                        println!("row trace t {:.1}: slot {i} at {:.1},{:.1} edge {} s {:.1} v {:.2} age {:.1} waits (mode {} room {room:.1} m) for slot {o} at {:.1},{:.1} edge {} s {:.1} v {:.2} held {bh} queued {bq} row_only {br:.1} age {ba:.1} lead (what {}, gap {:.1} m)", self.time, car.position[0], car.position[2], car.edge, car.s, car.speed, car.age, row_mode.unwrap_or(9), bp[0], bp[2], be, bs, bv, bl.0, bl.1);
                    }
                }
                let inside = map.slots_on(car.edge).iter().any(|sl| car.s >= sl.start && car.s <= sl.start + sl.len);
                let mode = row_mode.map(u32::from).or_else(|| map.slots_on(car.edge).iter().find(|sl| car.s >= sl.start && car.s <= sl.start + sl.len).map(|sl| map.mode(sl.object)));
                if let Some(mode) = mode.filter(|_| inside || row_mode.is_some()) {
                    let r = crate::calm::SlotReport { mode, waited: car.still, slot_blocked: c.row_wait, obstacle_ahead_m: if nearest.0 <= 30.0 { nearest.0 } else { f32::INFINITY }, speed: car.speed };
                    c.row_marked = self.calm.slot_report(&r, c.row_marked);
                }
            }
            let grade = car.forward[1];
            let mut mover = Mover { v: car.speed, a: car.a };
            mover.step(&plan, &kind_i.drive, grade, dt);
            let mut speed = mover.v;
            // Ours, not stock: a hard stop right at an obstacle (the stock mover has none).
            if nearest.0 < 0.2 {
                speed = 0.0;
            }
            if speed < 0.5 && nearest.0 < 6.0 {
                holds_red = nearest.1 == 2;
                // Behind the player, or behind a vehicle that stands behind the player.
                by_player = nearest.1 == 5 || (nearest.1 >= CAR && self.cars[(nearest.1 - CAR) as usize].queued);
            }
            let _ = stop_ahead;

            // ---- move
            let passed_rule = self.posted_pass(&car, &kind_i, speed * dt);
            let c = &mut self.cars[i];
            if let Some(r) = passed_rule {
                c.posted = r;
            }
            c.speed = speed;
            c.a = if speed == mover.v { mover.a } else { 0.0 };
            c.lanes = lanes;
            c.lanes_edge = c.edge;
            c.limit = limit;
            let step = speed * dt;
            c.s += step;
            c.travelled += step;
            if let Some((w, r)) = self.window {
                // 27.78 item 3: "ours cuts roads into 74 to 223 m edges, so about 7 km per 300 s of cruise km sits on edges the row does not
                // count; that part is a partition artifact". 27.78 item 7: merge consecutive same-road edges into lanes before the 80 m test.
                // The stock lane is the whole chain (27.19), so the test is on the chain's length, not the edge's.
                if (c.position[0] - w[0]).hypot(c.position[2] - w[1]) <= r {
                    self.stats.win_band_m[((speed / 5.0) as usize).min(6)] += f64::from(step);
                }
                if self.chains.total(c.edge).max(g.edges[c.edge as usize].length) >= 80.0 && (c.position[0] - w[0]).hypot(c.position[2] - w[1]) <= r {
                    self.stats.win_long_m += f64::from(step);
                }
            }
            if self.probe_edges.contains(&c.edge) {
                self.stats.probe_m += f64::from(step);
                self.stats.probe_s += f64::from(dt);
            }
            if self.slots[c.edge as usize].1 >= 2 {
                self.stats.multilane_m += f64::from(step);
                if let Some((w, r)) = self.window {
                    if (c.position[0] - w[0]).hypot(c.position[2] - w[1]) <= r {
                        self.stats.win_multilane_m += f64::from(step);
                    }
                }
            }
            Sim::lc_blend(c, step);
            c.still = if speed < 0.1 { c.still + dt } else { 0.0 };
            c.age += dt;
            let mut gone = false;
            while c.s >= g.edges[c.edge as usize].length {
                if c.path_len == 0 {
                    gone = true;
                    break;
                }
                c.s -= g.edges[c.edge as usize].length;
                c.prev_edge = c.edge;
                c.edge = c.path[0];
                c.path.copy_within(1.., 0);
                c.path[PATH - 1] = NONE;
                c.path_len -= 1;
            }
            // Stock removal (traffic-complete 10.2 steps 4 to 7): unseen for 4 s, outside every zone's keep region (30 s
            // predicted), and the trailer far end outside too. Occlusion is not modeled (removal.rs).
            let cam = &self.zones.z[crate::zones::F_CAM];
            if crate::removal::drawn(cam.position, cam.forward, [c.position[0], c.position[2]]) {
                c.unseen = 0.0;
            } else {
                c.unseen += dt;
            }
            let v = [c.forward[0] * speed, c.forward[2] * speed];
            let origin_kept = self.zones.keeps([c.position[0], c.position[2]], v);
            let far_end_kept = crate::removal::far_end([c.position[0], c.position[2]], [c.forward[0], c.forward[2]], self.kinds[i].back).map(|p| self.zones.keeps(p, v));
            let far = crate::removal::removable(c.unseen, origin_kept, far_end_kept);
            let ended = gone;
            if c.kill || far || ended || c.still > STUCK {
                c.alive = false;
                if self.time >= 20.0 {
                    self.stats.life_sum += f64::from(c.age);
                    self.stats.life_n += 1;
                }
                self.touching &= !(1u64 << i);
                if c.kill {
                    self.stats.despawned_young_crash += 1;
                } else if far {
                    self.stats.despawned_far += 1;
                } else if ended {
                    self.stats.despawned_end += 1;
                } else {
                    self.stats.despawned_stuck += 1;
                }
                continue;
            }
            (c.position, c.forward) = at(g, c.edge, c.s);
            // 27.93 item 4: the steer of the front wheel pair, from the tracked point at the front axle (forward only; this sim has no reverse).
            if kind_i.drag_len > 0.0 && dt > 0.0 {
                let ahead = c.s + kind_i.front_axle;
                let edge_len = g.edges[c.edge as usize].length;
                let (tracked, tangent) = if ahead <= edge_len || c.path_len == 0 { at(g, c.edge, ahead.min(edge_len)) } else { at(g, c.path[0], ahead - edge_len) };
                // 27.94 item 4: only a crash-revived vehicle on a flipped reverse segment skips this block; this sim has no such path, so all run it.
                // The state is seeded at spawn (27.94 items 2 and 3); a hand-placed car without a seed draws 0.
                c.steer = match c.steer_state.as_mut() {
                    Some(st) => {
                        let s = st.step(tracked, tangent, kind_i.drag_len);
                        if STEER_SEED_READ { s } else { 0.0 }
                    }
                    None => 0.0,
                };
            }
            // The body lies along the line through two points of its path, as one on two axles does,
            // not along the lane's direction at one point.
            let lead = if c.s + AXLE <= g.edges[c.edge as usize].length { Some(at(g, c.edge, c.s + AXLE).0) } else if c.path_len > 0 { Some(at(g, c.path[0], c.s + AXLE - g.edges[c.edge as usize].length).0) } else { None };
            let tail = if c.s >= AXLE { Some(at(g, c.edge, c.s - AXLE).0) } else if c.prev_edge != NONE { Some(at(g, c.prev_edge, (g.edges[c.prev_edge as usize].length + c.s - AXLE).max(0.0)).0) } else { None };
            if let (Some(a), Some(b)) = (tail, lead) {
                let d = [(b[0] - a[0]) as f32, (b[1] - a[1]) as f32, (b[2] - a[2]) as f32];
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if len > AXLE {
                    c.forward = d.map(|x| x / len);
                }
            }
            // ---- random lateral offset (spec 14), right of travel = forward x up
            c.lat_timer -= dt;
            if c.lat_timer <= 0.0 {
                let n = crate::lateral::normal(unit(xorshift(&mut c.rng)), unit(xorshift(&mut c.rng)));
                (c.lat_target, c.lat_timer) = crate::lateral::lateral_retarget(c.lat_target, n, unit(xorshift(&mut c.rng)), c.ch.s, 2.0 * kind_i.half_width, c.speed, kind_i.displacement_limit);
            }
            c.lat = crate::lateral::lateral_ease(c.lat, c.lat_target, dt, c.speed);
            if c.speed > 5.0 {
                self.stats.lat_sum += f64::from(c.lat);
                self.stats.lat_n += 1;
            }
            let lat = c.lat + c.lc_off;
            if lat != 0.0 {
                let f = c.forward;
                let h = f[0].hypot(f[2]).max(1e-6);
                c.position[0] += f64::from(-f[2] / h * lat);
                c.position[2] += f64::from(f[0] / h * lat);
            }
            let rw = c.row_only;
            c.held = holds_red;
            c.queued = by_player;
            alive += 1;
            at_red += u32::from(holds_red);
            row_holding += u32::from(row_mode.is_some());
            max_row_wait = max_row_wait.max(rw);
            queued += u32::from(by_player);
            self.stats.behind_player += u64::from(by_player);
            // Contact with the player: this vehicle's rectangle against the tractor's and the trailer's.
            let flat = c.forward[0].hypot(c.forward[2]).max(1e-6);
            let own = Part { position: c.position, forward: [c.forward[0] / flat, c.forward[2] / flat], front: kind_i.front, back: kind_i.back, half_width: kind_i.half_width };
            let touches = parts.iter().any(|p| own.overlaps(p));
            if touches && self.touching & (1u64 << i) == 0 {
                self.stats.touches += 1;
                // traffic-complete 9.3 with the truck as the other object (not AI): younger than 0.5 s, the vehicle leaves its lane
                // and gets the kill flag (removed at its next visit); older, the physics handler only: a crash never removes it.
                if crate::life::collision(c.age, false, 0.0, false) == crate::life::Collision::LeaveLaneAndKill {
                    c.kill = true;
                }
                if parked {
                    self.stats.drove_into_player += 1;
                    self.stats.drove_into_at = c.position;
                }
            }
            self.touching = self.touching & !(1u64 << i) | u64::from(touches) << i;
        }
        for (o, c) in out.iter_mut().zip(&self.cars) {
            *o = Pose { lead_kind: c.lead.0, lead_gap: c.lead.1, alive: c.alive, position: c.position, forward: c.forward, travelled: c.travelled, speed: c.speed, held: c.alive && c.held, row_hold: c.alive && c.row_only > 0.0, queued: c.alive && c.queued, edge: c.edge, s: c.s, safety: c.ch.s, steer: c.steer };
        }
        self.stats.queued = queued;
        self.stats.peak_queued = self.stats.peak_queued.max(queued);
        self.time += f64::from(dt);
        self.stats.steps += 1;
        self.stats.alive = alive;
        if self.time >= 20.0 {
            self.stats.live_sum += u64::from(alive);
            self.stats.live_steps += 1;
        }
        self.stats.peak_alive = self.stats.peak_alive.max(alive);
        self.stats.at_red = at_red;
        self.stats.row_holding = row_holding;
        self.stats.max_row_wait = self.stats.max_row_wait.max(max_row_wait);
        self.stats.peak_row_holding = self.stats.peak_row_holding.max(row_holding);
        self.stats.row_hold_steps += u64::from(row_holding);
        self.stats.peak_at_red = self.stats.peak_at_red.max(at_red);
    }

    /// Diagnostic dump (CLI `--queued`, outside the frame loop) for every vehicle
    /// within 40 m of the player or queued behind it, showing exact clearances
    /// and which obstacle rule triggers.
    /// One line per density rule now: name, type, f and n at the current hour, the count limit, live vehicles of
    /// its type, the timer, and how many spawn points carry it. For side-by-side checks with stock's rule objects.
    pub fn rule_report(&self) -> Vec<String> {
        let Some(density) = self.density.as_ref() else { return Vec::new() };
        let global = global_limit(G_TRAFFIC).min(self.kinds.len());
        density
            .rules
            .iter()
            .enumerate()
            .map(|(r, rule)| {
                let (f, n) = rule.at(self.hour);
                let points = self.cand_rules.iter().filter(|m| *m & (1u32 << r) != 0).count();
                let live = self.cars.iter().filter(|c| c.alive && c.vtype == self.rule_types[r]).count();
                format!("{:<16} {:<14} f {:.3} n {:5.2} limit {:2} live {:2} timer {:6.2} points {points}", rule.name, rule.vtype, f, n, count_limit(n, G_TRAFFIC, f32::INFINITY, global), live, self.timers[r].timer)
            })
            .collect()
    }

    pub fn diagnose_near_player(&self, player: &Player) -> Vec<String> {
        let g = &*self.graph;
        let parts = &player.parts[..player.count as usize];
        let mut lines = Vec::new();
        let mut ahead = [LanePoint::default(); AHEAD_POINTS];
        for (i, car) in self.cars.iter().enumerate() {
            if !car.alive {
                continue;
            }
            let dist = (car.position[0] - player.position[0]).hypot(car.position[2] - player.position[2]);
            if dist > 45.0 && !car.queued {
                continue;
            }
            let kind_i = self.kinds[i];
            let path = car.path;
            let path_len = car.path_len as usize;
            let mut taken = 0usize;
            let mut next = |_: &Graph, _: u32| {
                taken += 1;
                (taken <= path_len).then(|| path[taken - 1])
            };
            let reach = (car.speed * 8.0).max(60.0);
            let n = g.ahead(car.edge, car.s, reach, &mut next, &mut ahead);
            let pts = &ahead[..n];
            let mut detail = String::new();
            for (pi, part) in parts.iter().enumerate() {
                let ent_margin = part.enters(kind_i.half_width + SIDE_ROOM, pts);
                let ent_zero = part.enters(kind_i.half_width, pts);
                let sw_margin = sweep_part(part, pts, kind_i, SIDE_ROOM, 0.2);
                let sw_zero = sweep_part(part, pts, kind_i, 0.0, 0.0);
                use std::fmt::Write;
                let _ = write!(
                    detail,
                    " p{pi}(ent+={:?},ent0={:?},sw+={:?},sw0={:?})",
                    ent_margin, ent_zero, sw_margin, sw_zero
                );
            }
            let e = &g.edges[car.edge as usize];
            lines.push(format!(
                "slot {i:2} hw={:.2} v={:.2} queued={} held={} edge={} (item {} lane {} kind {}) at {:.1},{:.1} d={:.1}m{detail}",
                kind_i.half_width, car.speed, car.queued, car.held, car.edge, e.item, e.lane, e.kind, car.position[0], car.position[2], dist
            ));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line() -> Vec<LanePoint> {
        (0..=10).map(|k| LanePoint { position: [0.0, 0.0, -10.0 * f64::from(k)], edge: 0, distance: 10.0 * k as f32 }).collect()
    }

    fn part(x: f64, z: f64, forward: [f32; 2]) -> Part {
        Part { position: [x, 0.0, z], forward, front: 2.0, back: 6.0, half_width: 1.3 }
    }

    #[test]
    fn a_lane_enters_the_player_at_its_rear_end() {
        let pts = line();
        // Standing in the lane, looking along it: the rear end is 6 m behind the origin.
        let along = part(0.0, -50.0, [0.0, -1.0]).enters(1.2, &pts).unwrap();
        assert!((along - 44.0).abs() < 1e-3, "{along}");
        // Half in the lane: still in the way of a body 1.2 m to each side.
        assert!(part(2.0, -50.0, [0.0, -1.0]).enters(1.2, &pts).is_some());
        // In the next lane, 3.5 m over: clear.
        assert!(part(3.5, -50.0, [0.0, -1.0]).enters(1.2, &pts).is_none());
        // Across the lane: entered at its side, 1.3 m plus the widening before its axis.
        let across = part(0.0, -50.0, [1.0, 0.0]).enters(1.2, &pts).unwrap();
        assert!((across - 47.5).abs() < 1e-3, "{across}");
        // On a bridge 6 m above: clear.
        let mut high = part(0.0, -50.0, [0.0, -1.0]);
        high.position[1] = 6.0;
        assert!(high.enters(1.2, &pts).is_none());
    }

    #[test]
    fn rectangles_overlap_only_when_they_touch() {
        let a = part(0.0, 0.0, [0.0, -1.0]);
        assert!(a.overlaps(&part(0.0, 7.9, [0.0, -1.0])));
        assert!(!a.overlaps(&part(0.0, 8.1, [0.0, -1.0])));
        assert!(!a.overlaps(&part(2.7, 0.0, [0.0, -1.0])));
        assert!(a.overlaps(&part(2.5, 0.0, [0.0, -1.0])));
        // Turned 45 degrees beside it: the corner reaches over although the origins are 3.2 m apart.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        assert!(a.overlaps(&part(3.2, 2.0, [-s, -s])));
        assert!(!a.overlaps(&part(6.0, 2.0, [-s, -s])));
    }

    const MID: Character = Character { s: 0.5, p: 0.5 };
    const SUV: fn() -> Kind = || Kind::sized(2.3, 2.3, 1.05, false);

    /// One stock driving tick: lane speed `ls`, at most one lead.
    fn tick(m: &mut Mover, kind: &Kind, ls: f32, lead: Option<Lead>, dt: f32) {
        let mut plan = Plan::new(ls, m.v, &MID, kind.drive.deceleration_limit);
        if let Some(lead) = lead {
            follow(&mut plan, &MID, m.a, &lead, 0.0, 0.0);
        }
        m.step(&plan, &kind.drive, 0.0, dt);
    }

    #[test]
    fn free_road_reaches_the_limit_and_holds_it() {
        let mut m = Mover { v: 0.0, a: 0.0 };
        for _ in 0..3000 {
            tick(&mut m, &SUV(), 20.0, None, 1.0 / 30.0);
        }
        assert!((m.v - 20.0).abs() < 0.2, "{}", m.v);
    }

    #[test]
    fn stops_short_of_a_standing_obstacle() {
        let (mut m, mut gap) = (Mover { v: 20.0, a: 0.0 }, 150.0f32);
        for _ in 0..3000 {
            tick(&mut m, &SUV(), 20.0, Some(Lead { gap, v: 0.0, a: 0.0 }), 1.0 / 30.0);
            gap -= m.v / 30.0;
        }
        assert!(m.v < 0.05, "still moving at {}", m.v);
        assert!(gap > 0.0 && gap < MID.stop_distance() + 3.0, "gap {gap}");
    }

    #[test]
    fn follows_a_slower_vehicle_at_its_speed() {
        let (mut m, mut gap) = (Mover { v: 25.0, a: 0.0 }, 60.0f32);
        for _ in 0..6000 {
            tick(&mut m, &SUV(), 25.0, Some(Lead { gap, v: 10.0, a: 0.0 }), 1.0 / 30.0);
            gap += (10.0 - m.v) / 30.0;
        }
        assert!((m.v - 10.0).abs() < 0.3, "{}", m.v);
        // Settles between 0.8 and 1.3 spacing times behind (spec 6).
        let dg = MID.spacing_time() * 10.0;
        assert!(gap > MID.stop_distance() + 0.7 * dg && gap < MID.stop_distance() + 1.4 * dg, "gap {gap}");
    }

    #[test]
    fn free_adjacent_lane_passes_beside_trailer() {
        // SUV (half_width 1.05 m) in an adjacent lane 2.55 m from trailer center (0.20 m side clearance).
        let trailer = Part { position: [0.0, 0.0, -30.0], forward: [0.0, -1.0], front: 8.1, back: 8.2, half_width: 1.3 };
        let suv = SUV();
        let pts: Vec<LanePoint> = (0..=12).map(|k| LanePoint { position: [2.55, 0.0, -5.0 * f64::from(k)], edge: 0, distance: 5.0 * k as f32 }).collect();
        assert!(player_along(&trailer, &pts, suv, 30.0).is_none());

        // Gentle bend next to straight trailer where minimum clearance stays 0.15 m (>= SIDE_ROOM 0.05 m): still passes.
        let bend_pts: Vec<LanePoint> = (0..=12).map(|k| {
            let z = -5.0 * f64::from(k);
            let dz = z + 30.0;
            let x = 2.50 + 0.0015 * dz * dz * 0.1;
            LanePoint { position: [x, 0.0, z], edge: 0, distance: 5.0 * k as f32 }
        }).collect();
        assert!(player_along(&trailer, &bend_pts, suv, 30.0).is_none());
    }

    #[test]
    fn blocked_lane_stops_behind_trailer_without_overlap() {
        let trailer = Part { position: [0.0, 0.0, -40.0], forward: [0.0, -1.0], front: 8.1, back: 8.2, half_width: 1.3 };
        let suv = SUV();
        let mut s = 0.0f32;
        let mut m = Mover { v: 18.0, a: 0.0 };
        for _ in 0..600 {
            let pts: Vec<LanePoint> = (0..=14).map(|k| LanePoint { position: [0.0, 0.0, -f64::from(s) - 5.0 * f64::from(k)], edge: 0, distance: 5.0 * k as f32 }).collect();
            let away = (-40.0 + f64::from(s)).abs() as f32;
            let gap = player_along(&trailer, &pts, suv, away).map_or(f32::INFINITY, |a| a - suv.front);
            tick(&mut m, &suv, 20.0, Some(Lead { gap, v: 0.0, a: 0.0 }), 1.0 / 30.0);
            s += m.v / 30.0;
        }
        assert!(m.v < 0.05, "expected stop in blocked lane, v={}", m.v);
        let car_box = Part { position: [0.0, 0.0, -f64::from(s)], forward: [0.0, -1.0], front: suv.front, back: suv.back, half_width: suv.half_width };
        assert!(!car_box.overlaps(&trailer), "car overlapped trailer at s={s}");
    }

    #[test]
    fn more_kinds_than_pool_slots_never_index_past_the_pool() {
        // One straight 1 km main-network road lane through the player's spot.
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), ..Graph::default() };
        let car = Kind::sized(2.3, 2.3, 1.0, false);
        let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![car; MAX_VEHICLES + 8], MAX_VEHICLES, None);
        let player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..120 {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        assert!(sim.stats.spawned > 0);
    }


    #[test]
    fn rt_pool_trucks_a_truck_birth_is_not_refused_for_want_of_a_truck_slot() {
        // traffic-complete 27.72 item 6: stock has no class limit; a truck birth below the list cap is never refused by class,
        // whatever the earlier births were. Pool of 64 with 2 truck slots; ten truck births in a row, then ten car births.
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let graph = Arc::new(Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), ..Graph::default() });
        let truck_kind = Kind::sized(1.5, 7.0, 1.25, true);
        let few: Vec<Kind> = (0..MAX_VEHICLES).map(|i| if i < 2 { truck_kind } else { Kind::sized(2.3, 2.3, 1.0, false) }).collect();
        let all = vec![truck_kind; MAX_VEHICLES];
        let player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        let mut run = |kinds: &[Kind], free: bool| {
            let mut sim = Sim::new(graph.clone(), Arc::new(SignalSet::default()), kinds.to_vec(), 0, None);
            if free {
                sim.set_class_free();
            }
            sim.step(1.0 / 30.0, &player, &mut out);
            (0..12).filter(|&i| sim.try_spawn_at_s(&player, 0, Some(350.0 + 30.0 * i as f32), Some(true), None) == Spawn::Created).count()
        };
        // Reference: every slot a truck, so no class limit can bind (the other refusals of the lane, space and the keep zone, are the same draws).
        let reference = run(&all, false);
        assert!(reference > 2, "the lane must take more than two trucks for the test to mean anything: {reference}");
        assert_eq!(run(&few, true), reference, "class-free pool refused a truck birth by class");
        assert!(run(&few, false) <= 2, "control: the fixed pool binds at its truck slots");
    }

    #[test]
    fn density_rule_spawns_through_the_timer_and_its_points() {
        // traffic-complete 6.5 (the spawn check runs inside every attempt); traffic-complete 6 (the attempt); traffic-complete 5 (timers); traffic-complete 5.1 to 5.3: one road side (one point, group 1) carries the rule; its timer ticks every 0.1 s
        // and each expiry spawns at most one vehicle of the rule's type.
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [wts_nav::nlink::START_UNLINKED, 0] };
        let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), names: vec!["lane.a".to_string()].into(), ..Graph::default() };
        let car = Kind::sized(2.3, 2.3, 1.0, false);
        let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![car; 16], 16, None);
        let rule = crate::density::Rule { name: "r".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
        let mut density = Density::default();
        density.rules.push(rule);
        density.by_lane.insert("lane.a".into(), vec![0]);
        sim.set_density(density);
        let player = Player { position: [700.0, 0.0, 2000.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..(30 * 40) {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        // the lane is isolated: its middle (first source, in both zone volumes of the pair: two records, 27.61) and its unlinked start (second source, 27.37) are three points
        assert_eq!(sim.timers[0].group_points(1), 3);
        assert!(sim.type_spawns[0].1 > 0, "the rule never spawned");
    }

    /// One lane carrying rule 0 (`car`), one Traffic Area `city_area` carrying rule 1 (`car`) over `poly`; the candidate's
    /// merged rule mask after one step.
    fn gathered_mask(poly: Vec<[f64; 2]>, ranged: bool) -> u32 {
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), names: vec!["lane.a".to_string()].into(), ..Graph::default() };
        let mut signals = SignalSet::default();
        signals.areas.push(crate::areas::Area::new("city_area".into(), poly, 0.0));
        let mut sim = Sim::new(Arc::new(graph), Arc::new(signals), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let rule = |name: &str, ranged: bool| crate::density::Rule { name: name.into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged };
        let mut density = Density::default();
        density.rules.push(rule("s_lane", false));
        density.rules.push(rule("s_area", ranged));
        density.by_lane.insert("lane.a".into(), vec![0]);
        density.by_area.insert("city_area".into(), (vec![1], false));
        sim.set_density(density);
        let player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        sim.step(1.0 / 30.0, &player, &mut out);
        assert_eq!(sim.cand_rules.len(), 1);
        sim.cand_rules[0]
    }

    #[test]
    fn gather_is_wired_an_inside_area_rule_replaces_the_lane_rule_of_its_type() {
        // traffic-complete 3.6 step 2 through the sim's candidate refresh: inside the area only the area rule stays.
        let around = vec![[400.0, 1900.0], [1600.0, 1900.0], [1600.0, 2100.0], [400.0, 2100.0]];
        assert_eq!(gathered_mask(around, false), 0b10);
    }

    #[test]
    fn gather_is_wired_an_area_that_misses_the_spot_leaves_the_lane_rule() {
        // 3.4: not inside and not `ranged: true`: no record, the lane rule stays.
        let beside = vec![[600.0, 1900.0], [700.0, 1900.0], [700.0, 2100.0], [600.0, 2100.0]];
        assert_eq!(gathered_mask(beside, false), 0b01);
    }

    #[test]
    fn gather_is_wired_a_ranged_area_rule_beside_the_spot_is_added() {
        // 3.4 and 3.6 step 2: a ranged-only record (area within 250.25 m, spot outside) adds its rule and keeps the lane rule.
        let beside = vec![[600.0, 1900.0], [700.0, 1900.0], [700.0, 2100.0], [600.0, 2100.0]];
        assert_eq!(gathered_mask(beside, true), 0b11);
        // an area 300 m away is outside the octagon query
        let far = vec![[800.0, 1900.0], [900.0, 1900.0], [900.0, 2100.0], [800.0, 2100.0]];
        assert_eq!(gathered_mask(far, true), 0b01);
    }
    #[test]
    fn encroaching_curve_stops_before_corner_clip() {
        let trailer = Part { position: [0.0, 0.0, -25.0], forward: [0.0, -1.0], front: 8.1, back: 8.2, half_width: 1.3 };
        let suv = SUV();
        let pts: Vec<LanePoint> = (0..=10).map(|k| {
            let z = -4.0 * f64::from(k);
            // Starts 2.60 m to the right, then sweeps inward to 2.00 m beside the trailer (< 2.35 m contact).
            let x = 2.60 - 0.06 * f64::from(k);
            LanePoint { position: [x, 0.0, z], edge: 0, distance: 4.0 * k as f32 }
        }).collect();
        let along = player_along(&trailer, &pts, suv, 25.0).expect("encroaching curve must trigger stop");
        assert!(along > suv.front && along < 25.0, "unexpected stop distance {along}");
    }

    /// Edges 0, 1 and 2 (100 m each); `feeds` are the edges that continue into 2; edge 0 is not a road lane.
    fn fed_graph(feeds: &[u32]) -> Graph {
        let mk = |flags: u16, succ_start: u32, succ_count: u8| wts_nav::Edge { first_point: 0, succ_start, length: 100.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let (s0, s1) = (u8::from(feeds.contains(&0)), u8::from(feeds.contains(&1)));
        let edges = vec![mk(eflag::MAIN | eflag::NOT_ROAD_LANE, 0, s0), mk(eflag::MAIN, u32::from(s0), s1), mk(eflag::MAIN, 0, 0)];
        Graph { points: vec![[0.0, 0.0, 0.0], [100.0, 0.0, 0.0]].into(), edges: edges.into(), succ: vec![2u32; usize::from(s0 + s1)].into(), ..Graph::default() }
    }

    #[test]
    fn lanes_behind_refuse_a_lane_fed_only_by_a_lane_that_forbids_the_vehicle() {
        // traffic-complete 6.7: s = 5 < 3 v0 = 30 walks back; the only previous lane is not allowed and no merge: failure.
        let g = fed_graph(&[0]);
        let (at, prev) = predecessors(&g);
        assert_eq!(&prev[at[2] as usize..at[3] as usize], &[0]);
        assert!(!lanes_behind_ok(&g, &at, &prev, 2, 5.0, 10.0));
        // Past 3 v0 from the lane start: no walk.
        assert!(lanes_behind_ok(&g, &at, &prev, 2, 31.0, 10.0));
        // An allowed previous lane is kept (one allowed: no merge) and the walk ends at its start with no previous lanes.
        let g = fed_graph(&[0, 1]);
        let (at, prev) = predecessors(&g);
        assert!(lanes_behind_ok(&g, &at, &prev, 2, 5.0, 10.0));
        // No previous lanes at all: passes.
        assert!(lanes_behind_ok(&g, &at, &prev, 1, 5.0, 10.0));
    }

    /// A graph of `n` lanes of `len` m; `succ[i]` are the link-encoded successors of lane i.
    fn chain_graph(len: f32, succ: &[Vec<u32>]) -> Graph {
        let mut flat = Vec::new();
        let mut edges = Vec::new();
        for (i, list) in succ.iter().enumerate() {
            let _ = i;
            let e = wts_nav::Edge { first_point: 0, succ_start: flat.len() as u32, length: len, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: list.len() as u8, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
            flat.extend(list);
            edges.push(e);
        }
        Graph { points: vec![[0.0, 0.0, 0.0], [len, 0.0, 0.0]].into(), edges: edges.into(), succ: flat.into(), ..Graph::default() }
    }

    /// The occupants a spawn of a 2.3 m / 2.3 m vehicle at `s` on `edge` sees, for one car at `(car_edge, car_s)`.
    fn seen_through(g: Graph, edge: u32, s: f32, car_edge: u32, car_s: f32) -> Vec<crate::spawn_check::Occupant> {
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        sim.cars[0] = Car { alive: true, edge: car_edge, s: car_s, ..NO_CAR };
        let length = sim.graph.edges[edge as usize].length;
        let (mut occ, mut tmp) = (Vec::new(), Vec::new());
        sim.occupants_into(edge, &mut occ);
        sim.occupants_through_next(edge, length, s, 2.3, 2.3, &mut occ, &mut tmp);
        occ
    }

    #[test]
    fn spawn_occupants_walk_back_through_only_previous_lanes_6_6() {
        let cont = |e: u32| e;
        // Two-hop shift accumulation and the range cutoff (traffic-complete 6.6, 22.12 item 5): lanes of 100 m, range 154.6 m.
        // The query point is 7.3 m into lane 3; a car at 95 m on lane 1 is 112.3 m behind it: inside the range, though the summed
        // lane lengths (200 m) exceed s + range.
        let line = |n: usize| (0..n).map(|i| if i + 1 < n { vec![cont(i as u32 + 1)] } else { vec![] }).collect::<Vec<_>>();
        let occ = seen_through(chain_graph(100.0, &line(4)), 3, 5.0, 1, 95.0);
        assert_eq!(occ.len(), 1, "two hops back, inside the range, is seen");
        assert!((occ[0].pos - (95.0 - 200.0)).abs() < 1e-3, "shifted by both lane lengths: {}", occ[0].pos);
        // Lane 0 is three hops back: its near end is 200 m behind the lane start, past the range.
        assert!(seen_through(chain_graph(100.0, &line(4)), 3, 5.0, 0, 99.0).is_empty(), "past the range");
        // The 8-hop cap: 5 m lanes (range allows far more); the 8th previous lane is seen, the 9th is not.
        assert_eq!(seen_through(chain_graph(5.0, &line(12)), 11, 2.0, 3, 1.0).len(), 1, "8th previous lane");
        assert!(seen_through(chain_graph(5.0, &line(12)), 11, 2.0, 2, 1.0).is_empty(), "9th previous lane");
        // A merge (two previous lanes) ends the walk: lanes 0 and 1 both continue into 2, which continues into 3.
        let merge = vec![vec![cont(2)], vec![cont(2)], vec![cont(3)], vec![]];
        assert_eq!(seen_through(chain_graph(50.0, &merge), 3, 5.0, 2, 10.0).len(), 1, "the lane before the merge is seen");
        assert!(seen_through(chain_graph(50.0, &merge), 3, 5.0, 0, 10.0).is_empty(), "nothing past a merge");
        // Continue-only: a lane-change link into a lane is not a previous lane (lane 0 changes into 2, lane 1 continues into 2).
        let change = |e: u32| (link::CHANGE_LEFT << link::SHIFT) | e;
        let lanes = vec![vec![change(2)], vec![cont(2)], vec![], vec![]];
        assert_eq!(seen_through(chain_graph(50.0, &lanes), 2, 5.0, 1, 10.0).len(), 1, "the continue lane counts");
        assert!(seen_through(chain_graph(50.0, &lanes), 2, 5.0, 0, 10.0).is_empty(), "a lane-change link does not");
        // Ahead: one continue next lane is searched (shifted by this lane's length), a lane-change neighbor beside it does not
        // make it ambiguous, and two continue lanes search neither.
        let ahead = vec![vec![cont(1), change(2)], vec![], vec![]];
        let occ = seen_through(chain_graph(50.0, &ahead), 0, 40.0, 1, 3.0);
        assert_eq!(occ.len(), 1);
        assert!((occ[0].pos - 53.0).abs() < 1e-3);
        assert!(seen_through(chain_graph(50.0, &ahead), 0, 40.0, 2, 3.0).is_empty(), "a lane-change neighbor is not a next lane");
        let fork = vec![vec![cont(1), cont(2)], vec![], vec![]];
        assert!(seen_through(chain_graph(50.0, &fork), 0, 40.0, 1, 3.0).is_empty(), "two next lanes: none searched");
    }

    /// RT-A-NEAR-POINTS (traffic-complete 6.6 follow flag, 27.59 item 2): the free-space query also sees vehicles waiting in the group
    /// rules ahead and at a prefab's sibling start rule, at (lane end - s) + max(key, 0), key = distance before the rule minus the
    /// waiting vehicle's front. Fixture: lanes 0 and 1 (50 m) continue into lane 2; a spawn on lane 0 at s = 40 (10 m to the end).
    /// Rows: a standing held vehicle on lane 1 at s = 45 (5 m before the rule, front 2.3): key 2.7, occupant at 52.7; a moving one,
    /// an unheld standing one, and a lane that is not a sibling (fork: lane 0 continues into two): none. Prefab: lane 0 continues
    /// into lanes 1 and 2, spawn on lane 1 at s = 40, a held vehicle on lane 0 at s = 48 (2 m before): key 0, occupant at 50; a road
    /// lane in the same shape sees none from the sibling rule; with a vehicle already ahead on the lane the sibling rule adds none.
    #[test]
    #[ignore = "27.88 item 5: the stand-in is OFF (RT-QUEUE-MEMBERS); this was its behavior"]
    fn waiting_vehicles_of_group_rules_are_occupants_6_6_27_59() {
        let seen = |g: Graph, edge: u32, cars: &[(u32, f32, f32, bool, bool)], ahead: Option<f32>| {
            let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
            for (i, &(e, s, v, held, row)) in cars.iter().enumerate() {
                sim.cars[i] = Car { alive: true, edge: e, s, speed: v, held, row_only: if row { 1.0 } else { 0.0 }, ..NO_CAR };
            }
            let mut occ: Vec<crate::spawn_check::Occupant> = ahead.map(|p| crate::spawn_check::Occupant { pos: p, front: 2.3, back: 2.3, speed: 5.0, margin: 1.0 }).into_iter().collect();
            let n = occ.len();
            sim.occupants_waiting(edge, edge, 50.0, 40.0, 2.3, 2.3, &mut occ);
            occ.split_off(n)
        };
        let cont = |e: u32| e;
        let merge = || chain_graph(50.0, &[vec![cont(2)], vec![cont(2)], vec![]]);
        let q = seen(merge(), 0, &[(1, 45.0, 0.0, true, false)], None);
        assert_eq!(q.len(), 1, "a held vehicle on the sibling lane");
        assert!((q[0].pos - 52.7).abs() < 1e-3, "pos {}", q[0].pos);
        assert_eq!(seen(merge(), 0, &[(1, 45.0, 0.0, false, true)], None).len(), 1, "held by a right-of-way slot also waits");
        assert!(seen(merge(), 0, &[(1, 45.0, 3.0, true, false)], None).is_empty(), "moving: not waiting");
        assert!(seen(merge(), 0, &[(1, 45.0, 0.0, false, false)], None).is_empty(), "standing but held by nothing");
        assert!(seen(merge(), 0, &[(2, 5.0, 0.0, true, false)], None).is_empty(), "on the next lane: the next-lane query's, not the queue's");
        let fork = chain_graph(50.0, &[vec![cont(1), cont(2)], vec![], vec![]]);
        assert!(seen(fork, 0, &[(1, 45.0, 0.0, true, false)], None).is_empty(), "two next lanes: no group");
        let q = seen(merge(), 0, &[(1, 5.0, 0.0, true, false)], None);
        assert!((q[0].pos - 50.0 - 42.7).abs() < 1e-3, "45 m before the rule: key 42.7, pos {}", q[0].pos);
        assert!(seen(merge(), 0, &[(1, 45.0, 0.0, true, false)], Some(48.0)).len() == 1, "the nearest occupant still wins in the query");
        // Prefab sibling start rule.
        let prefab = |road: bool| {
            let mut g = chain_graph(50.0, &[vec![cont(1), cont(2)], vec![], vec![]]);
            if !road {
                let mut e = g.edges.to_vec();
                e.iter_mut().for_each(|e| e.kind = kind::PREFAB);
                g.edges = e.into();
            }
            g
        };
        let q = seen(prefab(false), 1, &[(0, 48.0, 0.0, true, false)], None);
        assert_eq!(q.len(), 1, "a vehicle waiting at the sibling start rule");
        assert!((q[0].pos - 50.0).abs() < 1e-3, "key below 0 counts as 0: pos {}", q[0].pos);
        assert!(seen(prefab(true), 1, &[(0, 48.0, 0.0, true, false)], None).is_empty(), "a road lane has no sibling start rule");
        assert!(seen(prefab(false), 1, &[(0, 48.0, 0.0, true, false)], Some(45.0)).is_empty(), "the base search found a vehicle: the sibling rule is not asked");
        // Behind: lanes 0 and 1 merge into lane 2 (the plain walk back stops at a merge); a spawn on lane 2 at s = 5 sees the vehicle
        // waiting on lane 0 at s = 45 (5 m before the rule) 5 m behind the lane start (origin at -5), and not a moving one.
        let q = seen(merge(), 2, &[(0, 45.0, 0.0, true, false)], None);
        assert_eq!(q.len(), 1, "a vehicle waiting on one of the merging lanes is behind the point");
        assert!((q[0].pos + 5.0).abs() < 1e-3, "pos {}", q[0].pos);
        assert!(seen(merge(), 2, &[(0, 45.0, 4.0, true, false)], None).is_empty());
        let single = chain_graph(50.0, &[vec![cont(1)], vec![]]);
        assert!(seen(single, 1, &[(0, 45.0, 0.0, true, false)], None).is_empty(), "one previous lane: the plain walk back has it already");
    }

    /// 27.88 item 5: with the queue membership unread, a standing held vehicle on a sibling lane adds no occupant.
    #[test]
    fn no_queue_occupants_while_membership_is_unread_27_88() {
        let cont = |e: u32| e;
        let g = chain_graph(50.0, &[vec![cont(2)], vec![cont(2)], vec![]]);
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        sim.cars[0] = Car { alive: true, edge: 1, s: 45.0, speed: 0.0, held: true, ..NO_CAR };
        let mut occ = Vec::new();
        sim.occupants_waiting(0, 0, 50.0, 40.0, 2.3, 2.3, &mut occ);
        assert!(occ.is_empty());
    }

    fn density_sim(vtype: &str) -> Sim {
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), names: vec!["lane.a".to_string()].into(), ..Graph::default() };
        let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 16], 16, None);
        let rule = crate::density::Rule { name: "r".into(), truck: false, vtype: vtype.into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
        let mut density = Density::default();
        density.rules.push(rule);
        density.by_lane.insert("lane.a".into(), vec![0]);
        sim.set_density(density);
        sim.fill_done = true; // these tests read the timers; the start fill has its own (27.44)
        sim
    }

    #[test]
    fn a_rule_spawns_only_after_the_model_wait() {
        // traffic-complete 6.2: the first expiry prepares a vehicle and ends "model not ready" (timer 1.0 s, no spawn); the
        // entry is ready a frame or two later, and the next expiry spawns it.
        let mut sim = density_sim("car");
        let player = Player { position: [700.0, 0.0, 2000.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        let (mut prepared_at, mut spawned_at) = (None, None);
        for k in 0..(30 * 20) {
            sim.step(1.0 / 30.0, &player, &mut out);
            let t = k as f32 / 30.0;
            if prepared_at.is_none() && !sim.prepared.entries.is_empty() {
                assert_eq!(sim.type_spawns[0].1, 0, "spawned inside the attempt that prepared");
                prepared_at = Some(t);
            }
            if spawned_at.is_none() && sim.type_spawns[0].1 > 0 {
                spawned_at = Some(t);
            }
        }
        let (p, s) = (prepared_at.expect("never prepared"), spawned_at.expect("never spawned"));
        assert!(s - p >= 0.95, "spawn {s} s, prepared {p} s");
    }

    #[test]
    fn a_type_without_the_road_tag_gets_no_point_on_a_road_lane() {
        // traffic-complete 3.1: the road rule allows only types tagged `road`; car_custom is not (4.1), so no point carries it.
        let mut sim = density_sim("car_custom");
        let player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..(30 * 10) {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        assert_eq!(sim.timers[0].group_points(1), 0);
        assert_eq!(sim.type_spawns[0].1, 0);
    }

    #[test]
    fn a_vehicle_younger_than_half_a_second_touching_the_truck_is_removed() {
        // traffic-complete 9.3 step 2 (kill flag, removed at the next visit); step 4: an older one is never removed by a crash.
        let run = |age: f32| {
            let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
            let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), ..Graph::default() };
            let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
            sim.cars[0] = Car { alive: true, edge: 0, s: 500.0, age, position: [1000.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            let truck = Part { position: [1000.0, 0.0, 2000.0], forward: [1.0, 0.0], front: 3.0, back: 3.0, half_width: 1.3 };
            let player = Player { position: [1000.0, 0.0, 2000.0], parts: [truck, Part::default()], count: 1, ..Player::default() };
            let mut out = [Pose::default(); MAX_VEHICLES];
            for _ in 0..3 {
                sim.step(1.0 / 30.0, &player, &mut out);
            }
            (sim.cars[0].alive, sim.stats.despawned_young_crash)
        };
        assert_eq!(run(0.0), (false, 1));
        assert_eq!(run(5.0), (true, 0));
    }

    /// traffic-complete 10.2 step 4 and 10.3, example 23 (27.45): a vehicle that was drawn leaves 4 s after its last draw, not at 800 m; one
    /// never drawn leaves at once. Rows: 30 m/s along a lane running away from the player; camera east (it is in the main view to 710 m,
    /// then 3.0 s to 800 m, so it goes about 1.0 s later at 830 m) and camera west (never drawn: unseen 1000, goes within a step of 800 m).
    #[test]
    fn a_drawn_vehicle_leaves_four_seconds_after_its_last_draw_and_an_undrawn_one_at_800_m_27_45() {
        let removal = |facing: f32| {
            let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
            let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), ..Graph::default() };
            let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
            sim.cars[0] = Car { alive: true, edge: 0, s: 700.0, speed: 30.0, limit: 40.0, age: 20.0, dead_end: true, position: [1200.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            let player = Player { position: [500.0, 0.0, 2000.0], parts: [Part { forward: [facing, 0.0], ..Part::default() }, Part::default()], count: 1, ..Player::default() };
            let mut out = [Pose::default(); MAX_VEHICLES];
            let (mut at, mut left, mut t) = (f64::NAN, f64::NAN, 0.0f64);
            for _ in 0..(30 * 10) {
                if !sim.cars[0].alive {
                    break;
                }
                at = sim.cars[0].position[0] - 500.0;
                if at > 710.0 && left.is_nan() {
                    left = t;
                }
                t += 1.0 / 30.0;
                sim.step(1.0 / 30.0, &player, &mut out);
            }
            assert_eq!(sim.stats.despawned_far, 1, "removed as a far vehicle (facing {facing})");
            (at, t - left)
        };
        let (drawn, after) = removal(1.0);
        assert!(drawn > 805.0 && (3.9..=4.2).contains(&after), "drawn to 710 m, removed 4 s later: {drawn} m, {after} s after leaving 710 m");
        let (undrawn, _) = removal(-1.0);
        assert!(undrawn < 803.0, "never drawn: removed within a step of 800 m, got {undrawn}");
    }

    #[test]
    fn a_vehicle_on_a_lane_with_no_next_lane_does_not_brake_and_is_removed_at_the_end_9_5a() {
        // traffic-complete 9.5a items 3 and 4 [code]: no braking for the lane end, removed within one cycle of reaching it; no standing there.
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), ..Graph::default() };
        let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        sim.cars[0] = Car { alive: true, edge: 0, s: 940.0, speed: 15.0, age: 20.0, dead_end: true, position: [1440.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        let player = Player { position: [1440.0, 0.0, 1900.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        let mut last_speed = 0.0;
        for _ in 0..(30 * 12) {
            if !sim.cars[0].alive {
                break;
            }
            last_speed = sim.cars[0].speed;
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        assert_eq!(sim.stats.despawned_end, 1, "removed at the lane end");
        assert!(last_speed > 10.0, "braked for the lane end: {last_speed}");
    }

    #[test]
    fn a_new_vehicle_overlapping_a_leader_is_removed_not_counted_as_an_overlap_9_3() {
        // The app overlap (t 44 s, 300 s run): a vehicle created inside the rectangle of the one ahead. Stock 9.3 step 2 removes the young one;
        // step 3 makes the older one ignore the contact. Two vehicles of 0.5 s or more touching stay counted.
        let run = |young: f32, old: f32| {
            let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
            let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), ..Graph::default() };
            let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
            // 3 m between origins with 2.3 m extents each way: the rectangles overlap by 1.6 m.
            sim.cars[0] = Car { alive: true, edge: 0, s: 500.0, age: young, position: [1000.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            sim.cars[1] = Car { alive: true, edge: 0, s: 503.0, age: old, position: [1003.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            let player = Player { position: [900.0, 0.0, 1900.0], ..Player::default() };
            let mut out = [Pose::default(); MAX_VEHICLES];
            sim.step(1.0 / 30.0, &player, &mut out);
            sim.step(1.0 / 30.0, &player, &mut out);
            (sim.cars[0].alive, sim.stats.min_gap < 0.0)
        };
        assert_eq!(run(0.0, 5.0), (false, false), "the new vehicle is removed, nothing counts as an overlap");
        assert_eq!(run(5.0, 5.0), (true, true), "two older vehicles overlapping stay counted");
    }

    #[test]
    fn a_junction_hold_counts_only_when_the_slot_is_the_nearest_obstacle() {
        // traffic-c4: the stat "longest wait at a hold" counted every stand with a slot ahead, red lights and dead ends included (8 to 12 s at Barstow, 0.5 s by this rule).
        assert!((junction_hold_time(1.0, true, 6, 0.0, 0.1) - 1.1).abs() < 1e-6);
        assert_eq!(junction_hold_time(1.0, true, 2, 0.0, 0.1), 0.0, "red light is nearer");
        assert_eq!(junction_hold_time(1.0, true, 4, 0.0, 0.1), 0.0, "dead end is nearer");
        assert_eq!(junction_hold_time(1.0, true, 6, 3.0, 0.1), 0.0, "moving");
        assert_eq!(junction_hold_time(1.0, false, 6, 0.0, 0.1), 0.0);
    }

    #[test]
    fn a_world_rule_within_its_radius_refuses_every_spawn() {
        // traffic-complete 6.10: W2 refuses within 600 m (3D) of the origin; the whole 1 km lane lies within 500 m of it.
        let run = |kind: &str| {
            let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
            let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), ..Graph::default() };
            let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 8], 8, None);
            sim.set_world_rules(vec![(kind.to_string(), [1000.0, 0.0, 2000.0])]);
            let player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
            let mut out = [Pose::default(); MAX_VEHICLES];
            for _ in 0..120 {
                sim.step(1.0 / 30.0, &player, &mut out);
            }
            sim.stats.spawned
        };
        assert_eq!(run("W2"), 0);
        // W1 is never tested.
        assert!(run("W1") > 0);
    }

    #[test]
    fn a_road_block_within_the_body_window_refuses_the_spawn() {
        // traffic-complete 6.9 (RQ-T4): kind A (`road_block`) window 20 m behind, 5 m ahead; kind D (`single_track`) 30 and 30.
        // Lane 0 (100 m) continues into lane 1 (carrying the rule at its start, path offset 100).
        let mk = |succ_count: u8, rule: u16| wts_nav::Edge { first_point: 0, succ_start: 0, length: 100.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: rule, lane: 0, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let g = |rule: &str| Graph { points: vec![[0.0, 0.0, 0.0], [100.0, 0.0, 0.0]].into(), edges: vec![mk(1, u16::MAX), mk(0, 0)].into(), succ: vec![1u32].into(), names: vec![rule.to_string()].into(), ..Graph::default() };
        let rb = g("road_block");
        assert!(danger_on_path(&rb, 0, 90.0, 96.0), "rule 4 m past the front");
        assert!(!danger_on_path(&rb, 0, 85.0, 94.0), "rule 6 m past the front");
        let st = g("single_track");
        assert!(danger_on_path(&st, 0, 65.0, 71.0), "single track 29 m ahead");
        assert!(!danger_on_path(&g("speed_limit"), 0, 90.0, 96.0), "other kinds are not tested");
        // The vehicle's own lane: a rule at its start lies behind the rear.
        assert!(danger_on_path(&rb, 1, 15.0, 20.0) && !danger_on_path(&rb, 1, 25.0, 30.0));
    }

    /// Two lanes of road item 7 (edge 0 left, edge 1 right), both continuing into item 8 (edge 2 left, edge 3 right); the planned path
    /// of the vehicle on edge 0 enters edge 3, the right lane: the route rule (24.4 c) asks for one step right.
    fn two_lane_split() -> Graph {
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, item: u32, lane: i16| wts_nav::Edge { first_point, succ_start, length: 1000.0, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let edges = vec![mk(0, 0, 1, 7, 0), mk(2, 1, 1, 7, 1), mk(4, 2, 0, 8, 0), mk(6, 2, 0, 8, 1)];
        let points = vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0], [500.0, 0.0, 2004.0], [1500.0, 0.0, 2004.0], [1500.0, 0.0, 2000.0], [2500.0, 0.0, 2000.0], [1500.0, 0.0, 2004.0], [2500.0, 0.0, 2004.0]];
        Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 4, point_start: 0, point_count: 8 }].into(), points: points.into(), edges: edges.into(), succ: vec![3u32, 3u32].into(), ..Graph::default() }
    }

    fn split_sim() -> Sim {
        let mut sim = Sim::new(Arc::new(two_lane_split()), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        let mut path = [NONE; PATH];
        path[0] = 3;
        sim.cars[0] = Car { alive: true, edge: 0, s: 700.0, speed: 20.0, age: 20.0, path, path_len: 1, position: [1200.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim
    }
    /// The two-lane split with edge 0 `length` long and one Traffic Area `rule` (urban when `urban`) over `poly`.
    fn area_split_sim(length: f32, poly: Vec<[f64; 2]>, urban: bool) -> Sim {
        let mut g = two_lane_split();
        let mut edges = g.edges.to_vec();
        edges[0].length = length;
        edges[1].length = length;
        g.edges = edges.into();
        let mut signals = SignalSet::default();
        signals.areas.push(crate::areas::Area::new("city_area".into(), poly, 0.0));
        let mut sim = Sim::new(Arc::new(g), Arc::new(signals), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        let mut density = Density::default();
        density.rules.push(crate::density::Rule { name: "s_lane".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false });
        density.by_area.insert("city_area".into(), (vec![], urban));
        sim.set_density(density);
        sim.cars[0] = Car { alive: true, edge: 0, s: 100.0, speed: 13.9, age: 20.0, position: [600.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim
    }

    #[test]
    fn lane_bit_20_is_set_inside_an_urban_area_and_clear_outside_every_one_27_13() {
        let around = vec![[400.0, 1900.0], [1600.0, 1900.0], [1600.0, 2100.0], [400.0, 2100.0]];
        let away = vec![[3000.0, 1900.0], [3200.0, 1900.0], [3200.0, 2100.0], [3000.0, 2100.0]];
        assert!(area_split_sim(1000.0, around.clone(), true).lane_urban(0), "inside a city_area polygon");
        assert!(!area_split_sim(1000.0, away, true).lane_urban(0), "outside every urban_area polygon");
        assert!(!area_split_sim(1000.0, around, false).lane_urban(0), "covered by an area whose rule is not urban");
    }

    #[test]
    fn a_road_lane_is_urban_only_when_both_ends_lie_inside_an_urban_area_27_18_add2() {
        // Edge 0 runs x 500..1500 at z 2000. Stock freeway rows (27.18 add. 2 item 3): start inside + end outside = rural;
        // both inside = urban; start outside + end inside = rural; both outside = rural.
        let poly = |x0: f64, x1: f64| vec![[x0, 1900.0], [x1, 1900.0], [x1, 2100.0], [x0, 2100.0]];
        assert!(area_split_sim(1000.0, poly(400.0, 1600.0), true).lane_urban(0), "both ends inside");
        assert!(!area_split_sim(1000.0, poly(400.0, 1000.0), true).lane_urban(0), "start inside, end outside: rural over the whole item");
        assert!(!area_split_sim(1000.0, poly(1000.0, 1600.0), true).lane_urban(0), "start outside, end inside: rural");
        assert!(!area_split_sim(1000.0, poly(3000.0, 3200.0), true).lane_urban(0), "both outside");
    }

    /// Edge 0 as a prefab lane `length` long from x 500 to `500 + length`, with urban Traffic Areas `areas` (name, polygon) as city areas.
    fn prefab_urban_sim(length: f32, areas: &[(&str, Vec<[f64; 2]>)]) -> Sim {
        let mut g = two_lane_split();
        let mut edges = g.edges.to_vec();
        edges[0].length = length;
        edges[0].kind = kind::PREFAB;
        g.edges = edges.into();
        let mut pts = g.points.to_vec();
        pts[1] = [500.0 + length, 0.0, 2000.0];
        g.points = pts.into();
        let mut signals = SignalSet::default();
        let mut density = Density::default();
        density.rules.push(crate::density::Rule { name: "s_lane".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false });
        for (name, poly) in areas {
            signals.areas.push(crate::areas::Area::new((*name).into(), poly.clone(), 0.0));
            density.by_area.insert((*name).into(), (vec![], true));
        }
        let mut sim = Sim::new(Arc::new(g), Arc::new(signals), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        sim.set_density(density);
        sim
    }

    #[test]
    fn a_short_prefab_lane_is_urban_only_when_both_ends_lie_in_one_urban_polygon_27_28_add2() {
        // Stock rows (27.28 addendum 2): 343 of 348 short lanes with both ends in one urban polygon had bit 20 set; the seam lanes with the
        // ends in two different urban polygons were clear (3 of 4 clear lanes); one end outside every urban polygon is rural.
        let poly = |x0: f64, x1: f64| vec![[x0, 1900.0], [x1, 1900.0], [x1, 2100.0], [x0, 2100.0]];
        let one = |sim: Sim| sim.lane_urban(0);
        assert!(one(prefab_urban_sim(100.0, &[("city_area", poly(400.0, 700.0))])), "both ends in one polygon");
        assert!(one(prefab_urban_sim(100.0, &[("city_area", poly(400.0, 700.0)), ("village_area", poly(2000.0, 2100.0))])), "both in one of two");
        assert!(!one(prefab_urban_sim(100.0, &[("city_area", poly(400.0, 550.0)), ("village_area", poly(550.0, 700.0))])), "seam: two different urban polygons");
        assert!(!one(prefab_urban_sim(100.0, &[("city_area", poly(400.0, 550.0))])), "start inside, end outside");
        assert!(!one(prefab_urban_sim(100.0, &[("city_area", poly(550.0, 700.0))])), "start outside, end inside");
        assert!(!one(prefab_urban_sim(100.0, &[("city_area", poly(3000.0, 3200.0))])), "both outside");
        // 130 m and longer: the start-point test stays (RT-URBAN-PREFAB2: windows inside one long prefab lane are unmeasured).
        assert!(one(prefab_urban_sim(200.0, &[("city_area", poly(400.0, 550.0))])), "200 m lane: start inside, end outside keeps the start test");
    }

    #[test]
    fn the_start_gate_lets_a_car_move_to_an_otherwise_unusable_urban_lane_27_13_24_12() {
        // Car on the right lane (edge 1, P = Q), target the left lane (edge 0, P 1 of 2, not the rightmost): usable only with bit 20
        // (24.12 rule 5) for a car of patience 0.5 at 13.9 m/s. Urban area: the gate passes; rural: it refuses.
        let around = vec![[400.0, 1900.0], [1600.0, 1900.0], [1600.0, 2100.0], [400.0, 2100.0]];
        let gate = |urban: bool| {
            let mut sim = area_split_sim(1000.0, around.clone(), urban);
            sim.cars[0] = Car { alive: true, edge: 1, s: 100.0, speed: 13.9, age: 20.0, position: [600.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            let rs = sim.lc_restrict(0);
            [-1, 1].map(|d| sim.lc_gate(0, d, rs))
        };
        assert!(gate(true).iter().any(|&g| g), "urban target lane: usable, a gate passes");
        assert!(!gate(false).iter().any(|&g| g), "same lanes outside an urban area: no gate passes");
    }

    #[test]
    fn the_urban_cache_is_reset_when_the_density_makes_an_area_urban_27_13() {
        let around = vec![[400.0, 1900.0], [1600.0, 1900.0], [1600.0, 2100.0], [400.0, 2100.0]];
        let mut sim = area_split_sim(1000.0, around, false);
        assert!(!sim.lane_urban(0), "rural, now cached");
        let mut density = Density::default();
        density.rules.push(crate::density::Rule { name: "s_lane".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false });
        density.by_area.insert("city_area".into(), (vec![], true));
        sim.set_density(density);
        assert!(sim.lane_urban(0), "the same edge reads urban after the reset");
    }

    #[test]
    fn an_urban_lane_under_500_m_gives_no_keep_right_but_a_rural_one_does_27_12_rule_1() {
        let around = vec![[400.0, 1900.0], [1600.0, 1900.0], [1600.0, 2100.0], [400.0, 2100.0]];
        assert_eq!(area_split_sim(400.0, around.clone(), true).lc_direction(0), 0, "urban, 400 m: no keep right");
        assert_eq!(area_split_sim(400.0, around.clone(), false).lc_direction(0), 1, "rural, 400 m: keep right");
        assert_eq!(area_split_sim(1000.0, around, true).lc_direction(0), 1, "urban, 1000 m with 900 m left: applies");
    }

    #[test]
    fn a_lane_change_moves_across_with_a_blend_and_no_jump_24_6() {
        let mut sim = split_sim();
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        let mut zs = Vec::new();
        for _ in 0..(30 * 6) {
            sim.step(1.0 / 30.0, &player, &mut out);
            zs.push(out[0].position[2]);
        }
        assert_eq!(sim.stats.lane_changes, 1, "one change");
        assert_eq!(sim.cars[0].edge, 1, "on the right lane");
        assert_eq!(sim.cars[0].lc_left, 0.0, "blend finished");
        let (lo, hi) = (zs.iter().copied().fold(f64::MAX, f64::min), zs.iter().copied().fold(f64::MIN, f64::max));
        assert!(lo < 2001.0 && hi > 2003.0, "moved across the 4 m spacing: {lo} {hi}");
        let jump = zs.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        assert!(jump < 0.2, "no jump between lanes: {jump} m per step");
    }

    #[test]
    fn keep_right_moves_a_vehicle_off_a_lane_that_is_not_the_rightmost_27_4() {
        // Edge 0 is P 1 of Q 2; the next lane (edge 2, item 8) is on another road item, so there is no route record.
        let run = |speed: f32, age: f32| {
            let mut sim = split_sim();
            sim.cars[0].path[0] = 2;
            sim.cars[0].speed = speed;
            sim.cars[0].age = age;
            let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
            let mut out = [Pose::default(); MAX_VEHICLES];
            let mut first = None;
            for k in 0..(30 * 6) {
                sim.step(1.0 / 30.0, &player, &mut out);
                if first.is_none() && sim.cars[0].edge == 1 {
                    first = Some(k as f32 / 30.0);
                }
            }
            (sim.stats.lane_changes, sim.cars[0].edge, first)
        };
        let (n, edge, _) = run(20.0, 20.0);
        assert_eq!((n, edge), (1, 1), "moved one lane right");
        // Age 0: the move waits for age 2.5 s (and the child's 1 s).
        let (n, edge, at) = run(20.0, 0.0);
        assert_eq!((n, edge), (1, 1));
        assert!(at.is_some_and(|t| t >= 2.4), "not before age 2.5 s: {at:?}");
    }

    #[test]
    fn a_vehicle_on_the_rightmost_lane_with_no_route_step_never_changes_lanes() {
        let mut sim = split_sim();
        sim.cars[0] = Car { edge: 1, position: [1200.0, 0.0, 2004.0], ..sim.cars[0] };
        sim.cars[0].path[0] = 3;
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..(30 * 6) {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        assert_eq!((sim.stats.lane_changes, sim.cars[0].edge), (0, 1));
    }

    /// `two_lane_split` with a `lane_join` rule on edge 3 (the right lane after the joint) and a mode-4 merge object whose slots
    /// are 5 m into edges 2 and 3 (traffic-complete 27.8). Vehicle 0 on the right lane (P 2 = Q 2) 100 m before the joint.
    fn merge_sim(other: bool) -> Sim {
        merge_sim_with(other, true, false)
    }

    fn merge_sim_with(other: bool, join: bool, turn: bool) -> Sim {
        let mut g = two_lane_split();
        let mut edges = g.edges.to_vec();
        edges[3].traffic_rule = if join { 0 } else { u16::MAX };
        g.edges = edges.into();
        g.names = vec!["lane_join".to_string()].into();
        if turn {
            // Bend the right merge lane piece (edge 3; the other vehicle on edge 2 goes straight) about 3.4 degrees at its middle: a turning vehicle at the slot.
            let mut pts = g.points.to_vec();
            let n = pts.len() as u32;
            pts.extend([[1500.0, 0.0, 2004.0], [2000.0, 0.0, 2004.0], [2500.0, 0.0, 2034.0]]);
            g.points = pts.into();
            let mut edges = g.edges.to_vec();
            edges[3].first_point = n;
            edges[3].point_count = 3;
            g.edges = edges.into();
        }
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        let map = crate::conflict::ConflictMap::from_objects(4, &[(4, &[(2, 5.0, 10.0, 12), (3, 5.0, 10.0, 12)])]);
        sim.slots[2] = (2, 2);
        sim.set_conflicts(Some(Arc::new(map)));
        let path = |e: u32| {
            let mut p = [NONE; PATH];
            p[0] = e;
            p
        };
        sim.cars[0] = Car { alive: true, edge: 1, s: 900.0, speed: 13.9, age: 20.0, path: path(3), path_len: 1, position: [1400.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        if other {
            // On the same (rightmost) lane toward the other merge slot, 40 m ahead; new (age 0). O on the rightmost lane gives bit 45 (J5), which
            // does not stop a move left; an O on the leftmost lane would give bit 44 and block it (the pair test).
            sim.cars[1] = Car { alive: true, edge: 1, s: 940.0, speed: 13.9, age: 0.0, path: path(2), path_len: 1, position: [1440.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        }
        sim
    }

    fn run_merge(mut sim: Sim) -> (u64, bool) {
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        let mut moved_left = false;
        for _ in 0..(30 * 6) {
            sim.step(1.0 / 30.0, &player, &mut out);
            moved_left |= sim.cars[0].alive && matches!(sim.cars[0].edge, 0 | 2);
        }
        (sim.stats.lane_changes, moved_left)
    }

    #[test]
    fn the_merge_participant_scan_is_skipped_where_no_lane_join_is_ahead_27_8() {
        // C9-FIX 2: bit 41 only acts together with bit 39 or 40, which need a lane_join rule on the route ahead, so the
        // O(vehicles) participant scan is not made without one. The same merge objects with the rule: the scan runs.
        let scans = |join: bool| {
            let mut sim = merge_sim_with(true, join, false);
            let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
            let mut out = [Pose::default(); MAX_VEHICLES];
            for _ in 0..(30 * 3) {
                sim.step(1.0 / 30.0, &player, &mut out);
            }
            sim.merge_scans.load(std::sync::atomic::Ordering::Relaxed)
        };
        assert!(scans(true) > 0, "with a lane_join ahead the participants are counted");
        assert_eq!(scans(false), 0, "no lane_join ahead: no participant scan");
    }

    #[test]
    fn a_lane_join_ahead_with_two_occupied_merge_slots_moves_the_rightmost_vehicle_left_27_8() {
        assert!(run_merge(merge_sim(true)).1, "bits 40 and 41: vehicle 0 moves left");
        assert_eq!(run_merge(merge_sim(false)), (0, false), "one occupied slot: stays and drives the merge curve");
    }


    /// RT-JOIN-417 (27.24 items 7 to 10) with RT-JOIN-FLAG (27.28 addendum): a straight vehicle on P2 of a Q2 lane, a mode-4 merge object ahead,
    /// the other participant O. `Some(d)`: O is `d` metres before its slot's start on lane `o_edge` (registered, distance > 0); `None`: O sits
    /// just inside the slot on edge 2 (distance <= 0), made rightmost (P2/Q2) so only the flag differs. No lane_join rule.
    fn pair_sim(o_edge: u32, o_before: Option<f32>) -> Sim {
        let mut sim = merge_sim_with(true, false, false);
        let mut path = [NONE; PATH];
        path[0] = 2;
        sim.cars[1] = match o_before {
            Some(d) => {
                sim.slots[2] = if o_edge == 0 { (1, 2) } else { (2, 2) };
                Car { alive: true, edge: o_edge, s: 1000.0 + 5.0 - 2.3 - d, speed: 0.0, age: 0.0, path, path_len: 1, position: [1440.0, 0.0, if o_edge == 0 { 2000.0 } else { 2004.0 }], forward: [1.0, 0.0, 0.0], ..NO_CAR }
            },
            None => {
                sim.slots[2] = (2, 2);
                Car { alive: true, edge: 2, s: 7.3, speed: 0.0, age: 0.0, position: [1507.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR }
            }
        };
        sim
    }

    #[test]
    fn bits_43_and_45_on_p2_of_q2_open_a_left_task_and_bit_44_does_not_27_24_j5() {
        // Stock rows (27.24 item 8, 417.4 m lane P2/Q2): O on the rightmost lane (bit 45) with its item holding an approaching vehicle (bit 43):
        // 13 of 26 passes moved left; O on the leftmost lane (bit 44; the 478.3 m lane): 0 of about 40.
        // 27.67: a vehicle registers on a mode 4 slot item inside 500 m of its start; O 3.5 m before its slot is registered and approaching: bit 43.
        assert!(run_merge(pair_sim(1, Some(3.5))).1, "O rightmost, 3.5 m before its slot: bits 43 + 45, vehicle 0 moves left");
        assert!(!run_merge(pair_sim(0, Some(3.5))).1, "O leftmost, 3.5 m before its slot: bits 43 + 44, vehicle 0 stays");
        // 27.67: 30 m before the slot is inside the 500 m horizon (registered); 520 m is outside: bit 43 clear, bit 45 alone opens no task.
        assert!(pair_sim(1, Some(30.0)).lc_restrict(0).bit(43), "O rightmost, 30 m before its slot: registered, bit 43");
        assert!(!pair_sim(1, Some(520.0)).lc_restrict(0).bit(43), "O rightmost, 520 m before its slot: not registered, bit 43 clear");
        // (b): the only vehicle has reached the slot start (distance <= 0): bit 43 clear, bit 45 only, no task.
        assert!(!run_merge(pair_sim(1, None)).1, "O rightmost, past its slot start: bit 45 only, vehicle 0 stays");
    }

    #[test]
    fn bit_43_counts_the_entries_of_the_other_item_inside_the_horizon_27_34() {
        // O (lowest index) has reached its slot (inside: not approaching); no other entry: bit 43 clear. Bit 45 alone.
        assert!(!pair_sim(1, None).lc_restrict(0).bit(43), "none approaching: bit 43 clear");
        assert!(pair_sim(1, None).lc_restrict(0).bit(45), "O rightmost: bit 45");
        // O 3.5 m before its slot start: registered and approaching.
        assert!(pair_sim(1, Some(3.5)).lc_restrict(0).bit(43), "approaching inside 4 m (3.5)");
        assert!(pair_sim(1, Some(480.0)).lc_restrict(0).bit(43), "480 m: inside the 500 m horizon of a mode 4 item, registered");
        assert!(!pair_sim(1, Some(520.0)).lc_restrict(0).bit(43), "520 m: outside the 500 m horizon, not registered");
        // No vehicle at all on O's item: no other participant, no bit 43.
        let mut empty = pair_sim(1, None);
        empty.cars[1].alive = false;
        assert!(!empty.lc_restrict(0).bit(43), "no vehicle: clear");
        // 27.68 item 1: the shape is the object's slot items, not vehicles: a third VEHICLE changes nothing, a third ITEM switches J5 off.
        let mut path = [NONE; PATH];
        path[0] = 2;
        let mut third = pair_sim(1, Some(3.5));
        third.cars[2] = Car { alive: true, edge: 1, s: 997.2, speed: 0.0, age: 0.0, path, path_len: 1, position: [1465.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        assert!(third.lc_restrict(0).bit(43), "a third vehicle: still two items, bit 43");
        let mut three = pair_sim(1, Some(3.5));
        three.set_conflicts(Some(Arc::new(crate::conflict::ConflictMap::from_objects(4, &[(4, &[(1, 5.0, 10.0, 12), (2, 5.0, 10.0, 12), (3, 5.0, 10.0, 12)])]))));
        assert_eq!(three.lc_restrict(0).0 & (7 << 43), 0, "three slot items: no J5 bit");
    }

    #[test]
    fn a_pass_vehicle_alone_never_sets_bit_43_on_its_own_object_27_68() {
        // Vehicle 0 alone: O is a static item, so bit 45 (P == Q) is there, bit 43 is not (27.68 item 6).
        let alone = pair_sim(1, None);
        let mut alone = { let mut s = alone; s.cars[1].alive = false; s };
        assert!(alone.lc_restrict(0).bit(45) && !alone.lc_restrict(0).bit(43), "alone: bit 45, no bit 43");
        // Its own chain reaching BOTH items (path 2 then 3, own item first = edge 2... here edge 3 first): the old per-item count registered it on
        // both and made O look occupied. One entry, on the first item reached: the pass vehicle never counts, wherever its chain goes.
        let mut path = [NONE; PATH];
        path[0] = 3;
        path[1] = 2;
        alone.cars[0].path = path;
        alone.cars[0].path_len = 2;
        assert!(!alone.lc_restrict(0).bit(43), "own chain through both items: still no bit 43");
        // Same on the other order.
        path[0] = 2;
        path[1] = 3;
        alone.cars[0].path = path;
        assert!(!alone.lc_restrict(0).bit(43), "own chain through both items, O first: still no bit 43");
    }

    #[test]
    fn a_vehicle_on_the_o_chain_inside_the_horizon_sets_bit_43_one_entry_per_object_27_68() {
        // pair_sim: vehicle 0's own item is on edge 3, O's on edge 2. Vehicle 1 on edge 1, 100 m before the slot of edge 2.
        let mut path = [NONE; PATH];
        path[0] = 2;
        let mut sim = pair_sim(1, Some(100.0));
        assert!(sim.lc_restrict(0).bit(43), "a vehicle on O's chain inside 500 m: bit 43");
        // Sibling-exclusive: the same vehicle whose chain reaches the own item FIRST holds its entry there, not on O (27.28 item 4a).
        path[0] = 3;
        path[1] = 2;
        sim.cars[1].path = path;
        sim.cars[1].path_len = 2;
        assert!(!sim.lc_restrict(0).bit(43), "its first item is the own one: no entry on O, bit 43 clear");
        // Past the first item's start but still inside it: its entry stays there, still none on O.
        sim.cars[1].edge = 3;
        sim.cars[1].s = 8.0;
        sim.cars[1].path_len = 0;
        assert!(!sim.lc_restrict(0).bit(43), "inside the own item: bit 43 clear");
        // Another vehicle beyond the horizon does not count; one 400 m away does.
        let far = pair_sim(1, Some(520.0));
        assert!(!far.lc_restrict(0).bit(43) && far.lc_restrict(0).bit(45), "520 m: bit 45 only");
        assert!(pair_sim(1, Some(400.0)).lc_restrict(0).bit(43), "400 m: bit 43");
    }

    #[test]
    fn a_slot_event_is_active_inside_500_m_at_modes_4_and_5_else_inside_0_25_v2_plus_50_27_67() {
        use crate::lane_change::{slot_horizon, slot_registered};
        assert_eq!((slot_horizon(4, 3.0), slot_horizon(5, 30.0)), (500.0, 500.0), "modes 4 and 5: constant 500 m");
        assert_eq!(slot_horizon(1, 20.0), 150.0, "other modes: 0.25 * 400 + 50");
        assert!(slot_registered(149.0, 2, 20.0) && !slot_registered(151.0, 2, 20.0));
        // Vehicle 0 straight on the right lane (J5 gate: bit 43 needs O registered, bit 41 needs both): its own event is active only inside H.
        // Mode 4: O (item on edge 2) 60 m before its slot, vehicle 0 on edge 1 at the same lane, 100 m / 400 m / 600 m before its own slot.
        let own_active = |s: f32, mode: u8| {
            let mut sim = merge_sim_with(true, false, false);
            let map = crate::conflict::ConflictMap::from_objects(4, &[(mode, &[(2, 5.0, 10.0, 12), (3, 5.0, 10.0, 12)])]);
            sim.set_conflicts(Some(Arc::new(map)));
            sim.cars[0].s = s;
            sim.cars[0].path_len = 1;
            sim.cars[1].s = 940.0;
            sim.lc_restrict(0).bit(45)
        };
        // Own slot 5 m + (1000 - s) - 2.3 ahead on its chain: s 600 is 402.7 m (inside 500), s 450 is 552.7 m (outside).
        assert!(own_active(600.0, 4), "mode 4, 402.7 m before the slot: active, J5 bit 45 from O");
        assert!(!own_active(450.0, 4), "mode 4, 552.7 m before the slot: not active");
        // The 500 m edge itself (d = 1002.7 - s): the 417.4 m lane's second us_12 registers at the same constant (stock: first bit 41 near s 92).
        assert!(!own_active(502.0, 4) && own_active(503.5, 4), "mode 4: registers between d 500.7 and 499.2 m");
        // Mode 1 at 13.9 m/s: H = 98.3 m; 82.7 m ahead is active, 152.7 m is not.
        let mut sim = merge_sim_with(true, false, true);
        sim.cars[0].path_len = 1;
        let map = crate::conflict::ConflictMap::from_objects(4, &[(1, &[(2, 5.0, 10.0, 12), (3, 5.0, 10.0, 12)])]);
        sim.set_conflicts(Some(Arc::new(map)));
        sim.cars[0].s = 920.0;
        assert!(sim.lc_restrict(0).bit(40), "mode 1, 82.7 m before the slot, speed 13.9: active (H 98 m)");
        sim.cars[0].s = 850.0;
        assert!(!sim.lc_restrict(0).bit(40), "mode 1, 152.7 m before the slot: not active (H 98 m)");
    }

    #[test]
    fn bit_45_blocks_a_move_right_27_24_j5() {
        // Vehicle 0 on the leftmost lane (edge 0, P1/Q2) would keep right; O on the rightmost lane (bit 45) blocks it (25.5 rule 3).
        let right_sim = |o_edge: u32| {
            let mut sim = merge_sim_with(true, false, false);
            let mut path = [NONE; PATH];
            path[0] = 3;
            sim.cars[0] = Car { edge: 0, path: { let mut p = [NONE; PATH]; p[0] = 2; p }, position: [1400.0, 0.0, 2000.0], ..sim.cars[0] };
            sim.cars[1] = Car { alive: true, edge: o_edge, s: 940.0, speed: 13.9, age: 0.0, path, path_len: 1, position: [1440.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            sim
        };
        let moved_right = |mut sim: Sim| {
            let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
            let mut out = [Pose::default(); MAX_VEHICLES];
            let mut right = false;
            for _ in 0..(30 * 6) {
                sim.step(1.0 / 30.0, &player, &mut out);
                right |= sim.cars[0].alive && matches!(sim.cars[0].edge, 1 | 3);
            }
            right
        };
        // 27.68 item 1: O is the object's other slot item, static: it blocks the move right whether or not a vehicle is near it.
        let mut no_o = right_sim(1);
        no_o.cars[1].alive = false;
        assert!(!moved_right(no_o), "no vehicle near O, O's lane rightmost: bit 45 still blocks");
        let mut left_o = right_sim(1);
        left_o.cars[1].alive = false;
        left_o.slots[3] = (1, 2);
        assert!(moved_right(left_o), "O's lane leftmost: bit 44 only, keep right moves vehicle 0");
        assert!(!moved_right(right_sim(1)), "O rightmost: bit 45 blocks the move right");
    }

    #[test]
    fn a_turning_vehicle_without_a_lane_join_at_two_occupied_merge_slots_moves_left_27_8_j6() {
        // J6 sets bit 40 for a turning vehicle with no lane_join; J2 sets bit 41; bit 40 with bit 41 returns -1 (25.5 rule 2a).
        let mut sim = merge_sim_with(true, false, true);
        sim.cars[0].path_len = 1;
        let (_, moved_left) = run_merge(sim);
        assert!(moved_left, "turning, no lane_join: vehicle 0 moves left");
        // O has reached its slot start (RT-JOIN-FLAG: an approaching O would set bit 43 and open the J5 task, a different rule).
        let (_, moved_left) = run_merge(pair_sim(1, None));
        assert!(!moved_left, "straight, no lane_join: vehicle 0 stays");
    }

    #[test]
    fn a_single_lane_or_lone_turning_car_at_a_merge_slot_gets_no_bit_40_27_8_j4() {
        // J4 preconditions of J6: own lane Q >= 2 and another participant. The full case (turn, Q 2, other car) still sets bit 40.
        let bit40 = |sim: &Sim| sim.lc_restrict(0).bit(40);
        let mut sim = merge_sim_with(true, false, true);
        sim.cars[0].path_len = 1;
        assert!(bit40(&sim), "turning, Q 2, another participant: bit 40");
        sim.slots[1] = (1, 1);
        assert!(!bit40(&sim), "Q 1: no bit 40");
        let mut alone = merge_sim_with(false, false, true);
        alone.cars[0].path_len = 1;
        assert!(!bit40(&alone), "no other participant: no bit 40");
    }

    #[test]
    fn a_turning_car_at_any_slot_mode_gets_bit_40_27_8_j6() {
        // J6 is not limited to modes 4 and 5: the same turning car with another participant still gets bit 40 at every mode.
        for mode in [0, 1, 3, 4, 5] {
            let mut sim = merge_sim_with(true, false, true);
            sim.cars[0].path_len = 1;
            // 27.67: the slot event must be active; 80 m from the slot is inside 0.25 v^2 + 50 = 98 m at 13.9 m/s (modes 0 to 3).
            sim.cars[0].s = 920.0;
            let map = crate::conflict::ConflictMap::from_objects(4, &[(mode, &[(2, 5.0, 10.0, 12), (3, 5.0, 10.0, 12)])]);
            sim.set_conflicts(Some(Arc::new(map)));
            let r = sim.lc_restrict(0);
            assert!(r.bit(40), "turning, Q 2, another participant, mode {mode}: bit 40");
            assert_eq!(r.bit(41), matches!(mode, 4 | 5), "bit 41 is only for modes 4 and 5 (mode {mode})");
        }
    }


    /// RT-OURS-LC (traffic-complete 27.22 item 2, measured at spot c): a vehicle that enters the rightmost lane of a multi-lane road
    /// from a prefab lane carrying the `lane_join` rule has bit 40 from its first sample on the lane, and opens the left task within
    /// 3.2 m of the lane start (4 of 4 stock P3/Q3 entrants; the P2/Q3 entrants from a prefab lane without the rule never opened one).
    fn entered_from(rule: bool, slots: (u8, u8), s: f32) -> Sim {
        let mut sim = merge_sim_with(false, false, false);
        let g = Arc::get_mut(&mut sim.graph).expect("the graph is not shared yet");
        let mut edges = g.edges.to_vec();
        edges[0].traffic_rule = if rule { 0 } else { u16::MAX };
        g.edges = edges.into();
        g.names = vec!["lane_join".to_string()].into();
        let mut succ = g.succ.to_vec();
        succ[0] = 1; // the rule lane (edge 0) continues into the road lane edge 1
        g.succ = succ.into();
        sim.roads = lane_wire::Roads::build(&sim.graph);
        sim.slots[1] = slots;
        sim.cars[0].s = s;
        sim.cars[0].path_len = 0;
        sim
    }

    #[test]
    #[ignore = "27.91 item 2: lane_join field unread (RT-JOIN-FIELD), join lanes unmarked"]
    fn a_lane_entered_from_a_lane_join_prefab_lane_arms_the_join_at_its_start_27_22() {
        // Rows: (rule on the lane before, P/Q, s on the lane, bit 40 expected). Stock: P3/Q3 from the rule lane: bit 40 at s 0.1 to 0.9
        // m; P2/Q3 and P1 entrants (no rule lane) never.
        let rows = [(true, (3, 3), 0.5, true), (true, (3, 3), 3.0, true), (true, (3, 3), 35.0, true), (true, (3, 3), 84.0, true), (false, (3, 3), 35.0, false), (false, (3, 3), 0.5, false), (true, (2, 3), 0.5, false), (false, (2, 3), 0.5, false)];
        for (rule, pq, s, want) in rows {
            let sim = entered_from(rule, pq, s);
            let r = sim.lc_restrict(0);
            assert_eq!(r.bit(40), want, "rule {rule} P{}/Q{} s {s}", pq.0, pq.1);
            assert_eq!(r.bit(41), rule, "bit 41 stand-in on every entrant of the rule lane (stock 10 of 10, P2 and P1 too): rule {rule} P{}/Q{} s {s}", pq.0, pq.1);
        }
    }

    #[test]
    #[ignore = "27.91 item 2: lane_join field unread (RT-JOIN-FIELD), join lanes unmarked"]
    fn a_vehicle_entering_the_p3_lane_from_a_lane_join_prefab_lane_moves_left_within_3_m_27_22() {
        let mut sim = entered_from(true, (3, 3), 1.0);
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        let mut at = None;
        for _ in 0..12 {
            sim.step(1.0 / 30.0, &player, &mut out);
            if at.is_none() && (sim.cars[0].lc_task.is_some() || sim.cars[0].lc_child.is_some()) {
                at = Some(sim.cars[0].s);
            }
        }
        assert!(at.is_some_and(|s| s <= 3.2), "the left task opens at s <= 3.2 m of the lane start (stock 1.7 to 3.2): {at:?}");
    }
    /// RT-OURS-LC (27.22 items 1 and 2, 27.19 item 2): stock's lane is the run of road pieces between two prefabs, and the lateral links
    /// of a road lane (change left / right) are not successors of the chain. Edges 0 and 1 (item 7) and 2 and 3 (item 8) each continue
    /// into the next piece and link to their neighbor lane.
    fn linked_pieces() -> Graph {
        let mut g = two_lane_split();
        let mut edges = g.edges.to_vec();
        for (e, start) in [(0usize, 0u32), (1, 2)] {
            edges[e].succ_start = start;
            edges[e].succ_count = 2;
        }
        g.succ = vec![2u32, 1 | (wts_nav::link::CHANGE_RIGHT << wts_nav::link::SHIFT), 3u32, wts_nav::link::CHANGE_LEFT << wts_nav::link::SHIFT].into();
        g.edges = edges.into();
        g
    }

    #[test]
    #[ignore = "27.91 item 2: lane_join field unread (RT-JOIN-FIELD), join lanes unmarked"]
    fn the_join_arming_covers_the_whole_chain_after_the_lane_join_prefab_up_to_the_next_prefab_27_23() {
        // Edge 0 carries lane_join and continues into edge 1 (road), then edge 3 (road). Edge 3 continues into edge 4, a second prefab lane
        // (not a road piece), whose own road piece 5 is beyond it. Edge 2 is the neighbor chain's piece. Stock (27.23 item 3): 5 of 5 births at
        // s 4 to 85 m of the stretch armed, so a vehicle on edge 3 is armed too; one past the next prefab is not.
        let mut g = linked_pieces();
        let mut edges = g.edges.to_vec();
        edges[0].traffic_rule = 0;
        edges[3].succ_start = 4;
        edges[3].succ_count = 1;
        let mut prefab = edges[3];
        prefab.kind = kind::PREFAB;
        prefab.succ_start = 5;
        let mut beyond = edges[3];
        beyond.succ_count = 0;
        edges.push(prefab);
        edges.push(beyond);
        g.edges = edges.into();
        g.names = vec!["lane_join".to_string()].into();
        let mut succ = g.succ.to_vec();
        succ[0] = 1;
        succ.push(4); // edge 3 -> prefab edge 4
        succ.push(5); // prefab edge 4 -> road edge 5
        g.succ = succ.into();
        let roads = lane_wire::Roads::build(&g);
        assert_eq!([roads.on_join_lane(1), roads.on_join_lane(3)], [true, true], "entry piece and the piece after it: a vehicle born at any s of the stretch is armed");
        assert_eq!([roads.on_join_lane(2), roads.on_join_lane(0), roads.on_join_lane(4), roads.on_join_lane(5)], [false; 4], "not a lateral neighbor, not the rule lane, not the next prefab, nothing past the next prefab");
    }

    #[test]
    fn a_visible_stopped_car_5_m_ahead_on_the_target_lane_refuses_the_move() {
        // Same road as the follower test: mover on edge 1 (s 1, 18 m/s), a stopped car on the target lane (edge 0) 5 m ahead of it.
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, item: u32, lane: i16, length: f32| wts_nav::Edge { first_point, succ_start, length, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let edges = vec![mk(0, 0, 0, 7, 0, 200.0), mk(2, 0, 0, 7, 1, 200.0)];
        let points = vec![[100.0, 0.0, 2000.0], [300.0, 0.0, 2000.0], [100.0, 0.0, 2004.0], [300.0, 0.0, 2004.0]];
        let g = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 2, point_start: 0, point_count: 4 }].into(), points: points.into(), edges: edges.into(), ..Graph::default() };
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        sim.cars[0] = Car { alive: true, edge: 1, s: 1.0, speed: 18.0, age: 20.0, position: [101.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim.cars[1] = Car { alive: true, edge: 0, s: 6.0, speed: 0.0, age: 0.3, position: [106.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        let score = sim.lc_eval(0, -1, false, 2.0, 2.0).score;
        assert!(score < sim.cars[0].ch.s, "the gate must refuse: score {score} against the bar {}", sim.cars[0].ch.s);
    }

    #[test]
    fn a_follower_two_pieces_behind_on_the_target_lane_blocks_the_move_27_22() {
        // Target lane (item 7, lane 0): edge 0 (60 m) after pieces 2 (6 m) and 3 (40 m); own lane edge 1 (item 7, lane 1). Vehicle 1 on edge 3
        // at 35 m/s is about 9 m behind the mover, so the gap rule refuses the move. A lookup one piece
        // back (edge 2 only) does not see it. Edge 2 is 6 m, edge 3 is 40 m: the follower is about 9 m behind.
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, item: u32, lane: i16, length: f32| wts_nav::Edge { first_point, succ_start, length, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let edges = vec![mk(0, 0, 0, 7, 0, 60.0), mk(2, 0, 0, 7, 1, 60.0), mk(4, 0, 1, 6, 0, 6.0), mk(6, 1, 1, 5, 0, 40.0)];
        let points = vec![[100.0, 0.0, 2000.0], [160.0, 0.0, 2000.0], [100.0, 0.0, 2004.0], [160.0, 0.0, 2004.0], [70.0, 0.0, 2000.0], [100.0, 0.0, 2000.0], [30.0, 0.0, 2000.0], [70.0, 0.0, 2000.0]];
        let g = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 4, point_start: 0, point_count: 8 }].into(), points: points.into(), edges: edges.into(), succ: vec![0u32, 2u32].into(), ..Graph::default() };
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        sim.cars[0] = Car { alive: true, edge: 1, s: 1.0, speed: 10.0, age: 20.0, position: [101.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        let follower_at = |sim: &mut Sim, edge: u32, s: f32| {
            sim.cars[1] = Car { alive: true, edge, s, speed: 35.0, age: 20.0, position: [0.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        };
        follower_at(&mut sim, 3, 38.0);
        let seen = sim.lc_eval(0, -1, false, 2.0, 2.0).score;
        follower_at(&mut sim, 2, 2.0);
        let near = sim.lc_eval(0, -1, false, 2.0, 2.0).score;
        sim.cars[1].alive = false;
        let free = sim.lc_eval(0, -1, false, 2.0, 2.0).score;
        assert!(free > 0.0, "no vehicle: the move is allowed ({free})");
        assert!(near < 0.3, "a fast follower on the piece before: refused ({near})");
        assert!(seen < 0.3, "a fast follower two pieces back: refused too ({seen})");
    }

    #[test]
    fn lateral_links_do_not_break_a_chain_of_road_pieces_27_19() {
        let g = linked_pieces();
        let chains = crate::route::Chains::build(&g, &|_| 2);
        assert_eq!((chains.total(0), chains.total(2), chains.offset(2)), (2000.0, 2000.0, 1000.0), "lane 0: pieces 0 and 2 are one lane");
        assert_eq!((chains.total(1), chains.total(3), chains.offset(3)), (2000.0, 2000.0, 1000.0), "lane 1: pieces 1 and 3 are one lane");
    }

    #[test]
    fn the_window_row_tests_the_stock_lane_not_the_cut_edge_27_78_item_3() {
        // 27.78 item 3: ours cuts roads into pieces under 80 m that stock books inside its long lane objects. Pieces 0 and 2 are one lane
        // (chain). Row (piece 60 m): chain 60 + 1000 m counts; the same piece in a chain of 60 + 10 m does not.
        let run = |second: f32| {
            let mut g = linked_pieces();
            let mut edges = g.edges.to_vec();
            edges[0].length = 60.0;
            edges[2].length = second;
            g.edges = edges.into();
            let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
            sim.slots[0] = (1, 2);
            sim.cars[0] = Car { alive: true, edge: 0, s: 10.0, speed: 13.9, age: 20.0, position: [1400.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            sim.cars[0].prev_edge = NONE;
            sim.window = Some(([1400.0, 2004.0], 400.0));
            let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
            let mut out = [Pose::default(); MAX_VEHICLES];
            sim.step(1.0 / 30.0, &player, &mut out);
            sim.stats.win_long_m
        };
        assert!(run(1000.0) > 0.0, "a 60 m piece of a 1060 m lane counts");
        assert_eq!(run(10.0), 0.0, "a 60 m piece of a 70 m lane does not");
    }

    #[test]
    #[ignore = "27.91 item 2: lane_join field unread (RT-JOIN-FIELD), join lanes unmarked"]
    fn the_left_move_fits_the_lane_not_the_short_first_piece_27_22() {
        // Rows (s on the 25.3 m first piece, speed): stock opened the task at s 1.7 to 3.2 m of the 182.2 m lane and moved at once;
        // ours judged "does the curve fit" on the 25.3 m piece, so the move waited for the next piece (27 m after entry).
        for (s, v) in [(0.5f32, 13.9f32), (1.0, 20.0), (2.0, 22.0)] {
            let mut g = linked_pieces();
            let mut edges = g.edges.to_vec();
            edges[1].length = 25.3;
            edges[3].length = 160.0;
            edges[0].traffic_rule = 0;
            g.edges = edges.into();
            g.names = vec!["lane_join".to_string()].into();
            let mut succ = g.succ.to_vec();
            succ[0] = 1; // the rule lane (edge 0) continues into the road lane edge 1
            g.succ = succ.into();
            let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
            sim.slots[1] = (3, 3);
            let mut path = [NONE; PATH];
            path[0] = 3;
            sim.cars[0] = Car { alive: true, edge: 1, s, speed: v, age: 20.0, path, path_len: 1, position: [1400.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            sim.cars[0].prev_edge = NONE;
            let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
            let mut out = [Pose::default(); MAX_VEHICLES];
            let mut at = None;
            for _ in 0..30 {
                sim.step(1.0 / 30.0, &player, &mut out);
                if at.is_none() && sim.cars[0].edge == 0 {
                    at = Some(sim.cars[0].travelled);
                }
            }
            assert!(at.is_some_and(|a| s + a < 25.3), "s {s} v {v}: the switch starts on the 25.3 m entry piece, not on the next one: {at:?}");
        }
    }

    #[test]
    fn keep_right_needs_an_empty_route_record_even_for_a_lane_on_another_road_item_27_12_rule_2() {
        // P 1 of 2 on edge 0, old and fast: keep right asks for +1. A record lane on another road item (edge 3, item 8) is no route-rule step
        // (route_next None) but the record is held, so keep right returns 0 (oracle rows: stock 0, ours +1).
        let mut sim = split_sim();
        sim.cars[0] = Car { alive: true, edge: 0, s: 100.0, speed: 13.9, age: 20.0, position: [600.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        assert_eq!(sim.lc_direction(0), 1, "empty record: keep right");
        sim.cars[0].route_sib = 3;
        assert!(sim.lc_route_next(0).is_none(), "another item: no route step");
        assert_eq!(sim.lc_direction(0), 0, "record held: no keep right");
    }

    /// Item 1 (2 lanes, 300 m: edges 0 and 1) then item 2 (2 lanes, 100 m: edges 2 and 3), the prefab approach. Lane 2 ends in a dead end
    /// (edge 4), lane 3 continues (edges 5, 6), so the sibling of lane 2 wins the route search.
    fn prefab_approach() -> Graph {
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, item: u32, lane: i16, length: f32| wts_nav::Edge { first_point, succ_start, length, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let mut edges = vec![mk(0, 0, 1, 1, 0, 300.0), mk(2, 1, 1, 1, 1, 300.0), mk(4, 2, 1, 2, 0, 100.0), mk(6, 3, 1, 2, 1, 100.0), mk(8, 4, 0, 3, 0, 100.0), mk(10, 4, 1, 4, 0, 100.0), mk(12, 5, 0, 5, 0, 400.0)];
        edges[4].kind = kind::PREFAB;
        edges[5].kind = kind::PREFAB;
        let pts = [([0.0, 300.0], 0.0), ([0.0, 300.0], 4.0), ([300.0, 400.0], 0.0), ([300.0, 400.0], 4.0), ([400.0, 500.0], 0.0), ([400.0, 500.0], 4.0), ([500.0, 900.0], 4.0)];
        let points: Vec<[f32; 3]> = pts.iter().flat_map(|&(x, z)| [[x[0], 0.0, 2000.0 + z], [x[1], 0.0, 2000.0 + z]]).collect();
        Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 7, point_start: 0, point_count: 14 }].into(), points: points.into(), edges: edges.into(), succ: vec![2u32, 3, 4, 5, 6].into(), ..Graph::default() }
    }

    #[test]
    fn a_record_from_the_tail_lane_120_m_before_a_prefab_holds_keep_right_27_15() {
        // Car on lane 0 of item 1 with 120 m left, planned onto lane 2 (item 2). The look-ahead (160 m) ends on item 2, where lane 3 beats
        // lane 2: the record is written there (another item), is held and blocks keep right. A plain road writes no record.
        let mut sim = Sim::new(Arc::new(prefab_approach()), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        sim.urban_lane[0].store(2, std::sync::atomic::Ordering::Relaxed); // urban bit set: the 160 m look-ahead (rural lanes look 500 m further, see the next test)
        let mut path = [NONE; PATH];
        path[0] = 2;
        sim.cars[0] = Car { alive: true, edge: 0, s: 180.0, speed: 13.9, age: 20.0, path, path_len: 1, position: [180.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim.plan(0);
        assert_eq!(sim.cars[0].route_sib, 3, "record = sibling of the tail lane");
        assert!(sim.lc_record_any(0) && sim.lc_route_next(0).is_none(), "held, on another item: no route step");
        assert_eq!(sim.lc_direction(0), 0, "record held: no keep right");
        sim.cars[0].s = 0.0;
        sim.cars[0].route_sib = NONE;
        sim.cars[0].sib_for = NONE;
        sim.plan(0);
        assert_eq!(sim.cars[0].route_sib, 3, "27.19: edges 0 and 2 are one chain lane (400 m), so 300 m left changes nothing: the tail is the own lane, written from the first tick");
    }
    #[test]
    #[ignore = "27.91 item 2: overtake timer unlinked (RT-OVT-LINK)"]
    fn held_up_behind_a_slower_vehicle_the_timer_runs_out_and_an_overtake_pulls_left_27_5() {
        // Vehicle 0 on the right lane (edge 1, P 2 of 2) behind vehicle 1, whose max speed is 6 m/s; the lane speed is 13.9 m/s.
        let mut sim = split_sim();
        sim.kinds[1].max_speed = 6.0;
        let path = |e: u32| {
            let mut p = [NONE; PATH];
            p[0] = e;
            p
        };
        sim.cars[0] = Car { alive: true, edge: 1, s: 100.0, speed: 10.0, age: 20.0, path: path(3), path_len: 1, position: [600.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim.cars[1] = Car { alive: true, edge: 1, s: 140.0, speed: 6.0, age: 20.0, path: path(3), path_len: 1, position: [640.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        let mut left_at = None;
        for k in 0..(30 * 30) {
            sim.step(1.0 / 30.0, &player, &mut out);
            if left_at.is_none() && sim.cars[0].edge == 0 {
                left_at = Some(k as f32 / 30.0);
            }
        }
        let t = left_at.expect("pulled out to the left lane");
        // Patience timer lerp(1, 4, 0.5) = 2.5 s at the most, plus closing in and the signal state.
        assert!(t > 1.0, "not at once: {t}");
        assert_eq!(sim.cars[0].edge, 1, "back on the right lane after the pass");
        assert!(sim.cars[0].s > sim.cars[1].s, "ahead of the slow vehicle");
    }

    /// RT-OVERTAKE-A (27.28 items 2-3, 27.5, 27.11): stock pulls out behind a stopped queue leader on the 162.2 m urban chain
    /// (bit 20 set). Vehicle at 12 m/s on the right lane (P2), leader stopped 50 m ahead, left lane free: the held-up timer
    /// (1 + 3p s) runs out, an overtake task opens and the pull to P1 happens within 6 s of the open.
    #[test]
    #[ignore = "27.91 item 2: overtake timer unlinked (RT-OVT-LINK)"]
    fn a_vehicle_held_up_behind_a_stopped_leader_on_a_short_urban_lane_pulls_out_27_28() {
        let around = vec![[-300.0, 1900.0], [1600.0, 1900.0], [1600.0, 2100.0], [-300.0, 2100.0]];
        let mut sim = area_split_sim(162.2, around, true);
        sim.kinds[1].max_speed = 0.0;
        assert!(sim.lane_urban(1), "bit 20 set on the short lane");
        let mut path = [NONE; PATH];
        path[0] = 3;
        sim.cars[0] = Car { alive: true, edge: 1, s: 6.0, speed: 12.0, age: 20.0, path, path_len: 1, position: [506.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim.cars[1] = Car { alive: true, edge: 1, s: 56.0, speed: 0.0, age: 20.0, path, path_len: 1, position: [556.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        let player = Player { position: [560.0, 0.0, 1900.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        let (mut opened, mut pulled, mut on_left) = (None, None, false);
        for k in 0..(30 * 12) {
            sim.step(1.0 / 30.0, &player, &mut out);
            let t = k as f32 / 30.0;
            if opened.is_none() && sim.stats.overtakes > 0 {
                opened = Some(t);
            }
            if pulled.is_none() && sim.stats.overtake_pulls > 0 {
                pulled = Some(t);
            }
            if sim.cars[0].edge == 0 {
                on_left = true;
            }
            if sim.cars[0].edge == 1 {
                assert!((sim.cars[0].s - sim.cars[1].s).abs() > 3.0, "overlaps the stopped leader at t {t}: {} vs {}", sim.cars[0].s, sim.cars[1].s);
            }
        }
        let o = opened.expect("the held-up timer ran out and opened an overtake task");
        let p = pulled.expect("the opened overtake never pulled out");
        assert!(p - o <= 6.0, "pull-out {p} s after open {o} s");
        assert!(on_left, "the pull ended on the left lane (edge 0)");
    }

    /// Three lanes of road item 7 (edges 0 to 2, edge 2 rightmost) continuing into item 8 (edges 3 to 5); every lane of item 7 enters
    /// the rightmost lane of item 8 (edge 5), so a vehicle on edge 1 holding the planned path [5] has to move right to take its exit.
    fn three_lane_exit() -> Graph {
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, item: u32, lane: i16| wts_nav::Edge { first_point, succ_start, length: 1000.0, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let edges = vec![mk(0, 0, 1, 7, 0), mk(2, 1, 1, 7, 1), mk(4, 2, 1, 7, 2), mk(6, 3, 0, 8, 0), mk(8, 3, 0, 8, 1), mk(10, 3, 0, 8, 2)];
        let mut points = Vec::new();
        for (n, z) in [2000.0, 2004.0, 2008.0, 2000.0, 2004.0, 2008.0].into_iter().enumerate() {
            let (a, b) = if n < 3 { (500.0, 1500.0) } else { (1500.0, 2500.0) };
            points.extend([[a, 0.0, z], [b, 0.0, z]]);
        }
        Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 6, point_start: 0, point_count: 12 }].into(), points: points.into(), edges: edges.into(), succ: vec![5u32, 5u32, 5u32].into(), ..Graph::default() }
    }

    #[test]
    #[ignore = "27.91 item 2: overtake timer unlinked (RT-OVT-LINK)"]
    fn an_overtake_wait_ends_when_the_leader_pulls_away_and_the_vehicle_takes_its_exit_27_5() {
        // Vehicle 0 on the middle lane (edge 1) is held up by vehicle 1 (left lane, set as its leader), which accelerates away from 6 m/s; its exit is on the right. The
        // overtake task starts in Wait (the gap never closes) and, while it is set, the route change never starts.
        // Declared stub (traffic-c11): the stock exit of Wait is unread; Wait ends once the vehicle is no longer held up.
        let mut sim = Sim::new(Arc::new(three_lane_exit()), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        sim.kinds[1].max_speed = 30.0;
        let mut path = [NONE; PATH];
        path[0] = 5;
        sim.cars[0] = Car { alive: true, edge: 1, s: 600.0, speed: 6.0, age: 20.0, path, path_len: 1, held_mark: true, ot: Some(crate::lane_change::Overtake::Wait), ot_lead: 1, position: [1100.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim.cars[1] = Car { alive: true, edge: 0, s: 660.0, speed: 6.0, age: 20.0, position: [1160.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        let mut ended = None;
        let mut took_exit = false;
        for k in 0..(30 * 40) {
            sim.step(1.0 / 30.0, &player, &mut out);
            if ended.is_none() && sim.cars[0].ot.is_none() {
                ended = Some(k as f32 / 30.0);
            }
            took_exit |= sim.cars[0].edge == 2;
        }
        assert!(ended.is_some(), "the leader pulled away but the overtake task never ended");
        assert!(took_exit, "the vehicle took its exit to the right lane");
    }

    #[test]
    fn a_spawned_vehicle_starts_its_held_up_timer_at_1_plus_3p_27_11() {
        // Same single lane as the world-rule test; W1 is never tested, so spawns go through.
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), ..Graph::default() };
        let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 8], 8, None);
        let player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        for _ in 0..600 {
            if sim.cars.iter().any(|c| c.alive) {
                break;
            }
            let truck = ([player.position[0], player.position[2]], player.parts[0].forward);
            sim.zones.update(truck, truck, 0.1);
            sim.calm.tick(0.1);
            sim.prepared.frame_resident(0.1);
            sim.refresh_candidates(&player);
            sim.spawn(&player, 0.1);
        }
        let spawned: Vec<Car> = sim.cars.iter().copied().filter(|c| c.alive).collect();
        assert!(!spawned.is_empty(), "no vehicle spawned");
        for c in spawned {
            assert!((c.held_t - (1.0 + 3.0 * c.ch.p)).abs() < 1e-6, "T0 = 1 + 3p: {} for p {}", c.held_t, c.ch.p);
        }
    }

    /// A graph of one lane from `a` to `b` (x, z) at height 0.
    fn one_lane(a: [f32; 2], b: [f32; 2]) -> Graph {
        one_lane_flags(a, b, eflag::MAIN)
    }

    fn one_lane_flags(a: [f32; 2], b: [f32; 2], flags: u16) -> Graph {
        let length = (b[0] - a[0]).hypot(b[1] - a[1]);
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [wts_nav::nlink::START_UNLINKED, 0] };
        Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[a[0], 0.0, a[1]], [b[0], 0.0, b[1]]].into(), edges: vec![edge].into(), names: vec!["lane.a".to_string()].into(), ..Graph::default() }
    }

    /// RT-DENS-A-CENSUS (traffic-complete 2.2, 27.32 item 5): a lane's spawn point is its item's candidate point, t = 0.5 of the
    /// lane, slid only on lanes longer than Z = 200 m (F_cam: remove_max 800 - spawn_max 600). Rows: 59.7 m lane (stock births
    /// s 30 to 40, the middle); 1000 m lane 1000 m ahead (d 1000 > 800: slide in by min(1.5 x 200 / 1000, 0.5) = 0.3 against
    /// the road direction), the same lane run backward (same place); 600 m lane 500 m ahead (d < 600: slide out by 0.25
    /// along the road direction).
    #[test]
    fn the_spawn_spot_is_the_item_candidate_point_27_32() {
        let spot = |a: [f32; 2], b: [f32; 2]| {
            let mut sim = Sim::new(Arc::new(one_lane(a, b)), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
            let truck = ([1000.0, 2000.0], [0.0, 1.0]);
            sim.zones.update(truck, truck, 0.1);
            sim.spawn_spot(0, false)
        };
        let row = |got: f32, want: f32, what: &str| assert!((got - want).abs() < 0.01, "{what}: s {got} want {want}");
        row(spot([1000.0, 2300.0], [1000.0, 2359.7]), 29.85, "59.7 m lane, no slide");
        row(spot([1000.0, 2500.0], [1000.0, 3500.0]), 200.0, "1000 m lane away from the owner, slid in");
        row(spot([1000.0, 3500.0], [1000.0, 2500.0]), 800.0, "the same lane run backward");
        row(spot([1000.0, 2200.0], [1000.0, 2800.0]), 450.0, "600 m lane, slid out toward its forward end");
    }

    /// 2.2 (Z and the slide belong to the owner zone of the item's list) / 27.53: a back-list item slides by B_cam (Z 150,
    /// remove_max 250, spawn_max 100, reversed forward), not by F_cam. Row shaped like item 189942 at spot c: 270 m lane, middle 257 m
    /// behind the owner, running 18 deg off the side axis. Back owner: d 257 > 250, slide in by 1.5 x 7 / 270 against g = -0.31, so
    /// t = 0.539 (s 145.5) and the point stays outside the back band. Read with F_cam it slid out to the lane end (s 270): the near
    /// point stock's list lacks.
    #[test]
    fn a_back_list_item_slides_by_the_back_owner_zone_27_53() {
        let n = 0.95f32.hypot(0.312);
        let u = [0.95 / n, 0.312 / n];
        let a = [1000.0 - u[0] * 135.0, 1743.0 - u[1] * 135.0];
        let b = [1000.0 + u[0] * 135.0, 1743.0 + u[1] * 135.0];
        let mut sim = Sim::new(Arc::new(one_lane(a, b)), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let owner = ([1000.0, 2000.0], [0.0, 1.0]);
        sim.zones.update(owner, owner, 0.1);
        let back = sim.spawn_spot(0, true);
        assert!((back - 145.5).abs() < 0.3, "back list: s {back} want 145.5");
        let front = sim.spawn_spot(0, false);
        assert!((front - 270.0).abs() < 0.3, "front list (F_cam): s {front} want 270");
    }

    #[test]
    fn a_short_lane_spawns_at_its_middle_27_32() {
        let mut sim = Sim::new(Arc::new(one_lane([1000.0, 2150.0], [1000.0, 2090.3])), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let rule = crate::density::Rule { name: "r".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
        let mut density = Density::default();
        density.rules.push(rule);
        density.by_lane.insert("lane.a".into(), vec![0]);
        sim.set_density(density);
        sim.fill_done = true;
        sim.birth_trace = true;
        let mut player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        player.parts[0].forward = [0.0, -1.0];
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..(30 * 30) {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        assert!(!sim.birth_log.is_empty(), "no birth");
        for l in sim.birth_log.iter().take(1) {
            let s: f32 = l.split(" s ").nth(1).and_then(|r| r.split(' ').next()).and_then(|v| v.parse().ok()).unwrap();
            assert!((s - 29.85).abs() < 5.0, "first birth off the middle (later ones fit behind earlier vehicles, 6.6): {l}");
        }
    }


    /// A player at (1000, 2000) heading 0 (forward -z), zones updated, on a sim over `one_lane(a, b)`.
    fn gather_sim(a: [f32; 2], b: [f32; 2]) -> (Sim, Player) {
        let mut sim = Sim::new(Arc::new(one_lane(a, b)), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let mut player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        player.parts[0].forward = [0.0, -1.0];
        let truck = ([1000.0, 2000.0], [0.0, -1.0]);
        sim.zones.update(truck, truck, 0.1);
        sim.refresh_candidates(&player);
        assert_eq!(sim.candidates.len(), 1, "the lane is a candidate");
        (sim, player)
    }

    /// RT-DENS-A-GATHER (traffic-complete 2.2, 27.36 items 1 and 5a/5b), player heading 0, forward -z. Rows (stock rule, from the
    /// gather volume of 2.2; today any of the four zones accepts): a lane 300 m east is in no list (stock: no point; ours: F_cam
    /// accepts it outside its cone); a lane 300 m behind meets the back volume, but B_cam refuses d > 250 (stock: no point; ours:
    /// F_cam accepts it).
    #[test]
    fn no_point_beside_or_far_behind_the_player_27_36() {
        let (sim, _) = gather_sim([1300.0, 2000.0], [1300.0, 1940.0]);
        assert!(sim.zones.accepts([1300.0, 1970.0], [0.0, -1.0]), "the old any-zone accept took it");
        assert_eq!(sim.list_of(0), None, "300 m east: no list");
        assert!(!sim.point_exists(0));
        let (sim, _) = gather_sim([1000.0, 2330.0], [1000.0, 2270.0]);
        assert!(sim.zones.accepts([1000.0, 2300.0], [0.0, -1.0]), "the old any-zone accept took it");
        assert_eq!(sim.list_of(0), Some(true), "300 m behind meets the back volume");
        assert!(!sim.point_exists(0), "B_cam: d 300 > remove_max 250");
    }

    /// Row: a 12 m lane along the wedge edge 5 m outside the 45 degree front wedge (112 m ahead-right): the item is gathered only
    /// when its stored box (27.49) reaches the wedge. A box tight on the lane: not gathered; the same box 6 m wider on x and z:
    /// gathered in the front list; no stored box: the 10.125 m point bound reaches it. F_cam then refuses it (cone below 600 m).
    #[test]
    fn the_stored_box_decides_the_gather_27_36() {
        let (a, b) = (83.07f32, 76.0f32);
        let (p, q) = ([1000.0 + a, 2000.0 - b], [1000.0 + a + 8.6, 2000.0 - b - 8.6]);
        let tight = |pad: f32| {
            let on = |f: fn([f32; 2]) -> f32| (f(p).min(f(q)) - pad, f(p).max(f(q)) + pad);
            let (x, z, s, d) = (on(|v| v[0]), on(|v| v[1]), on(|v| (v[0] + v[1]) / 2.0), on(|v| (v[0] - v[1]) / 2.0));
            // minimums then maximums on x, y, z, (x+z)/2, (x-z)/2
            [x.0, -1.0, z.0, s.0, d.0, x.1, 1.0, z.1, s.1, d.1]
        };
        let gather = |kdop: [f32; 10]| {
            let mut g = one_lane(p, q);
            g.items = vec![wts_nav::ItemInfo { uid: 1, flags: 0, aux: 0, kdop }].into();
            let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
            let mut player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
            player.parts[0].forward = [0.0, -1.0];
            let truck = ([1000.0, 2000.0], [0.0, -1.0]);
            sim.zones.update(truck, truck, 0.1);
            sim.refresh_candidates(&player);
            sim
        };
        assert_eq!(gather(tight(0.0)).list_of(0), None, "stored box tight on the lane: outside the wedge");
        let sim = gather(tight(6.0));
        assert_eq!(sim.list_of(0), Some(false), "stored box 6 m wider: in the front list");
        assert!(!sim.point_exists(0), "F_cam refuses it inside 600 m off the 50 degree cone (27.36 item 2)");
        assert_eq!(gather([0.0; 10]).list_of(0), Some(false), "no stored box: the 10.125 m point bound");
    }


    /// Rows: 150 m behind inside the back wedge, same way as the player: registered and accepted; 90 m behind (inside the 40
    /// degree cone, d < 100): refused.
    #[test]
    fn the_back_list_accepts_by_the_back_pair_27_36() {
        let (sim, _) = gather_sim([1000.0, 2180.0], [1000.0, 2120.0]);
        assert_eq!(sim.list_of(0), Some(true));
        assert!(sim.point_exists(0), "150 m behind accepts");
        let (sim, _) = gather_sim([1000.0, 2120.0], [1000.0, 2060.0]);
        assert_eq!(sim.list_of(0), Some(true));
        assert!(!sim.point_exists(0), "90 m behind inside the 40 degree cone refuses");
    }

    /// 27.61 items 2 and 3 (RT-REC-DOUBLE): a pair's list is the camera zone's gather plus the truck zone's gather, with no merge, so an
    /// item whose bound meets both volumes has two records; one volume, one; the front list leaves only an item of the back list.
    #[test]
    fn an_item_in_both_zone_volumes_of_a_pair_has_two_points_27_61() {
        let (mut sim, _) = gather_sim([1000.0, 2180.0], [1000.0, 2120.0]);
        assert_eq!(sim.point_copies(0), 2, "150 m behind, camera and truck at one place: both back volumes meet");
        let cam = ([1000.0, 2000.0], [0.0, -1.0]);
        sim.zones.update(cam, ([1000.0, 1600.0], [0.0, -1.0]), 0.1);
        assert_eq!(sim.point_copies(0), 1, "truck 400 m ahead: only the camera's back volume meets");
        let (sim, _) = gather_sim([1000.0, 2120.0], [1000.0, 2060.0]);
        assert_eq!(sim.point_copies(0), 0, "refused by the cone: no records");
        let (sim, _) = gather_sim([1000.0, 1400.0], [1000.0, 1340.0]);
        assert_eq!(sim.list_of(0), Some(false));
        assert_eq!(sim.point_copies(0), 2, "front list, both front volumes");
    }

    /// Row: an item in the front list leaves the back list. A 190 m lane 60 m east running through both volumes: the back pair
    /// would accept its middle (d 60, beside the player, same way), the front pair refuses (d < 80), so no point exists.
    #[test]
    fn an_item_in_the_front_list_is_not_tested_by_the_back_pair_27_36() {
        let (sim, _) = gather_sim([1060.0, 2095.0], [1060.0, 1905.0]);
        assert_eq!(sim.list_of(0), Some(false), "front list first");
        assert!(sim.zones.accepts_list(true, [1060.0, 2000.0], [0.0, -1.0]), "the back pair alone would accept");
        assert!(!sim.point_exists(0));
    }

    /// RT-A-NEAR-POINTS (traffic-complete 27.59 item 1, 2.3 items 2 and 3): a road lane is kept at its point only when more than
    /// 15 m of it lie past the point; a road has no same-item successor to rescue it. Rows: item 189926 (29.3 m, point at the middle,
    /// 14.65 m past it) has no point; item 190030 (59.7 m) has one; the 15 m edge is exclusive (30 m: 15.0 past, none; 30.2 m: one).
    #[test]
    fn a_road_lane_with_15_m_or_less_past_its_point_has_no_point_27_59() {
        let rows = [(29.3f32, false, "189926"), (59.7, true, "190030"), (30.0, false, "30.0 m: exactly 15 past"), (30.2, true, "30.2 m: 15.1 past")];
        for (len, want, what) in rows {
            let (sim, _) = gather_sim([1000.0, 2180.0], [1000.0, 2180.0 - len]);
            assert_eq!(sim.list_of(0), Some(true), "{what}: gathered by the back volume");
            assert_eq!(sim.point_exists(0), want, "{what}");
        }
    }

    fn prefab_lane(a: [f32; 2], b: [f32; 2], links: u8) -> Graph {
        let length = (b[0] - a[0]).hypot(b[1] - a[1]);
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::PREFAB, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [links, 0] };
        // 27.87: the nodes carry a stored direction, here the lane's.
        let lane_dir = { let (dx, dz) = (b[0] - a[0], b[1] - a[1]); let l = dx.hypot(dz).max(1e-6); [dx / l, dz / l] };
        Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[a[0], 0.0, a[1]], [b[0], 0.0, b[1]]].into(), edges: vec![edge].into(), names: vec!["lane.a".to_string()].into(), items: vec![wts_nav::ItemInfo { uid: 1, flags: 0, aux: 0, kdop: [0.0; 10] }].into(), prefab_nodes: vec![wts_nav::PrefabNode { prefab: 1, pos: [f64::from(a[0]), 0.0, f64::from(a[1])], dir: lane_dir }, wts_nav::PrefabNode { prefab: 1, pos: [f64::from(b[0]), 0.0, f64::from(b[1])], dir: lane_dir }].into(), ..Graph::default() }
    }

    /// 27.29 / 27.30 wiring: a road lane carries only the rules of the vehicle types its lane type's access word admits. Word
    /// with the car bit only: the truck_light rule gets no entry on the lane; with both bits: both.
    #[test]
    fn a_lane_carries_only_the_rules_its_access_word_admits_27_30() {
        let run = |word: u64| {
            let mut sim = Sim::new(Arc::new(one_lane([1000.0, 2180.0], [1000.0, 2120.0])), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
            let rule = |vtype: &str| crate::density::Rule { name: vtype.into(), truck: false, vtype: vtype.into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
            let mut density = Density::default();
            density.rules.extend([rule("car"), rule("truck_light")]);
            density.by_lane.insert("lane.a".into(), vec![0, 1]);
            density.lane_access.insert("lane.a".into(), word);
            density.type_bits.extend([("car".to_string(), 0usize), ("truck_light".to_string(), 3usize)]);
            sim.set_density(density);
            sim.edge_rules[0]
        };
        assert_eq!(run(0b0001), 0b01, "car bit only");
        assert_eq!(run(0b1001), 0b11, "car and truck_light bits");
        assert_eq!(run(0), 0, "no_vehicles");
    }

    /// 6.11a item 1 / 27.40: the route's class test on a road lane reads the lane's access word, not the rules that happen to name the lane
    /// type: a truck_light vehicle may drive on (be routed onto) a lane whose rule list holds only the car rule when the word admits it, and
    /// is refused when the word lacks its bit (RT-REMOVAL-LIFE: vehicles ended at a lane end 53 m into a prefab because the next road lane
    /// named only the car rule).
    #[test]
    fn the_route_class_test_reads_the_access_word_not_the_rule_list_6_11a() {
        let run = |word: u64| {
            let mut sim = Sim::new(Arc::new(one_lane([1000.0, 2180.0], [1000.0, 2120.0])), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
            let rule = |vtype: &str| crate::density::Rule { name: vtype.into(), truck: false, vtype: vtype.into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
            let mut density = Density::default();
            density.rules.extend([rule("car"), rule("truck_light")]);
            density.by_lane.insert("lane.a".into(), vec![0]);
            density.lane_access.insert("lane.a".into(), word);
            density.type_bits.extend([("car".to_string(), 0usize), ("truck_light".to_string(), 3usize)]);
            sim.set_density(density);
            (sim.route_class_ok(0, 0), sim.route_class_ok(1, 0))
        };
        assert_eq!(run(0b1001), (true, true), "word admits car and truck_light: both routed, though only the car rule names the lane");
        assert_eq!(run(0b0001), (true, false), "word with the car bit only refuses the truck_light vehicle");
    }

    /// 6.11a item 1 / 27.30 item 5 (RT-PREFAB-ACCESS-WORD): a prefab lane's class test reads its curve's own access word (the curve's
    /// rule folded onto the all-types word), not the rule-list proxy. A curve with no access rule admits every type; a curve whose rule
    /// word lacks a type refuses that type in the route score and gets no gathered rule of that type.
    #[test]
    fn a_prefab_curve_access_word_refuses_the_types_it_lacks_6_11a_27_30() {
        let run = |rule: Option<&str>| {
            let mut g = prefab_lane([1000.0, 2180.0], [1000.0, 2120.0], 0);
            if let Some(r) = rule {
                g.names.push(r.to_string());
                let mut edges = g.edges.to_vec();
                edges[0].traffic_rule = (g.names.len() - 1) as u16;
                g.edges = edges.into();
            }
            let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
            let rule = |vtype: &str| crate::density::Rule { name: vtype.into(), truck: false, vtype: vtype.into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
            let mut density = Density::default();
            density.rules.extend([rule("car"), rule("truck_light")]);
            density.type_bits.extend([("car".to_string(), 0usize), ("truck_light".to_string(), 3usize)]);
            density.curve_access.insert("trucks_only".into(), 0b1000);
            sim.set_density(density);
            (sim.route_class_ok(0, 0), sim.route_class_ok(1, 0), sim.edge_asked[0])
        };
        let none = run(None);
        assert_eq!((none.0, none.1), (true, true), "no access rule: the all-types word, both pass");
        let (car, truck, asked) = run(Some("trucks_only"));
        assert_eq!((car, truck), (false, true), "the curve word has the truck_light bit only");
        assert_eq!(asked & 0b11, 0b10, "no car rule is gathered on the curve, the truck_light rule is");
        let other = run(Some("cross_line"));
        assert_eq!((other.0, other.1), (true, true), "a rule with no word of its own leaves the all-types word");
    }

    /// Prefab lanes are candidates (2.2 other lane items, 2.3, 27.38). Rows, player at (1000, 2000) heading 0: a 60 m prefab lane
    /// starting 760 m ahead (the item's farthest node inside 800 m; front list, d >= spawn_max) running away is a first-source point; its start is also unlinked
    /// (a second-source point); registered with the rule as prefab points; a 14 m lane gives no point (15 m rule); a lane 300 m
    /// east is in no list and, being linked (it has a previous lane), makes no second-source point either.
    #[test]
    fn prefab_lanes_make_points_27_38() {
        let setup = |a: [f32; 2], b: [f32; 2], links: u8| {
            let mut sim = Sim::new(Arc::new(prefab_lane(a, b, links)), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
            let rule = crate::density::Rule { name: "r".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
            let mut density = Density::default();
            density.rules.push(rule);
            density.by_lane.insert("lane.a".into(), vec![0]);
            sim.set_density(density);
            let mut player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
            player.parts[0].forward = [0.0, -1.0];
            let truck = ([1000.0, 2000.0], [0.0, -1.0]);
            sim.zones.update(truck, truck, 0.1);
            sim.cand_rules.clear();
            sim.candidates_at = [f64::NAN; 2];
            sim.refresh_candidates(&player);
            sim
        };
        let sim = setup([1000.0, 1240.0], [1000.0, 1300.0], wts_nav::nlink::START_UNLINKED);
        assert_eq!(sim.prefab.points.len(), 1, "one node, one direction");
        let e = sim.prefab_exists();
        assert!(e[0][0] > 0, "first source: front list, 700 m ahead");
        assert!(e[0][1] > 0, "second source: unlinked start inside 800 m");
        assert_eq!(sim.rule_points[0][0].len(), 3, "first source twice (27.61) and second source registered, flagged PREFAB: {:?}", sim.rule_points[0]);
        assert!(sim.rule_points[0][0].iter().all(|k| k & PREFAB != 0));
        let sim = setup([1000.0, 1286.0], [1000.0, 1300.0], wts_nav::nlink::START_UNLINKED);
        assert!(sim.prefab.points.is_empty(), "14 m lane: nothing more than 15 m past the node");
        let mut sim = setup([1300.0, 2000.0], [1300.0, 1940.0], wts_nav::nlink::START_UNLINKED);
        assert!(sim.prefab_exists()[0][0] == 0, "300 m east: in no list");
        let mut sim = setup([1300.0, 2000.0], [1300.0, 1940.0], 0);
        sim.build_prefab([1000.0, 2000.0]);
        assert!(sim.prefab_exists()[0][1] == 0, "linked start: no second-source point");
    }

    /// RT-LINK (spec 27.45 item 4): "unlinked" is the item's node flag (`Edge::start_unlinked`), not lane geometry. A lane with no previous
    /// lane whose start node has an item beyond (flag clear: stock 205031 and 205107 at the ring) makes no second-source point and
    /// gets only the ordinary reach; the same lane with the flag set makes one.
    #[test]
    fn a_lane_start_with_an_item_beyond_is_no_second_source_point_even_with_no_previous_lane_27_45() {
        let (a, b) = ([1000.0f32, 2600.0], [1000.0f32, 2660.0]);
        let mut linked = one_lane(a, b);
        linked.edges = linked.edges.iter().map(|e| wts_nav::Edge { reserved: [0, 0], ..e.clone() }).collect::<Vec<_>>().into();
        let truck = ([1000.0, 2000.0], [0.0, -1.0]);
        let player = Player { position: [1000.0, 0.0, 2000.0], parts: [Part { forward: [0.0, -1.0], ..Part::default() }, Part::default()], ..Player::default() };
        let mut sim = Sim::new(Arc::new(linked), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        sim.zones.update(truck, truck, 0.1);
        sim.refresh_candidates(&player);
        assert_eq!(sim.candidates.len(), 1, "600 m behind is inside the ordinary reach");
        assert!(!sim.second_point_exists(0), "node flag clear: linked, no second source");
        let (sim, _) = gather_sim(a, b);
        assert!(sim.second_point_exists(0), "node flag set: unlinked, second source");
    }

    /// Spec 27.50 item 7: a free road end gives a second-source point only when the item's flag words allow it. Rows (27.49 item 5):
    /// item 15125 (header 0xac0000a, road 0xc20080, bit 22 set): stock dropped it; 15575 (0xa900e4a, 0xc20084): kept; 15587 (header
    /// bit 25 only): kept; road bit 25 set: no point. Same lane, same place, only the item's flag words differ.
    #[test]
    fn a_free_road_end_needs_its_item_flags_to_allow_it_27_50() {
        let with = |header: u32, road: u32| {
            let mut g = one_lane([1000.0, 2600.0], [1000.0, 2660.0]);
            g.items = vec![wts_nav::ItemInfo { uid: 1, flags: road, aux: header, kdop: [0.0; 10] }].into();
            let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
            let mut player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
            player.parts[0].forward = [0.0, -1.0];
            let truck = ([1000.0, 2000.0], [0.0, -1.0]);
            sim.zones.update(truck, truck, 0.1);
            sim.refresh_candidates(&player);
            sim.second_point_exists(0)
        };
        assert!(with(0xa900e4a, 0xc20084), "15575: kept");
        assert!(with(0x3a80000a, 0x20081), "15587: header bit 25 alone: kept");
        assert!(!with(0xac0000a, 0xc20080), "15125: header bit 22: dropped");
        assert!(!with(0xa900e4a, 0x2000000), "road bit 25: no point");
    }

    /// Second source (traffic-complete 2.2 item 5g, 27.37): an unlinked lane start is a point of its own at the node, accepted when
    /// any zone keeps a 50 km/h vehicle there driving along the lane; no spawn_min, no cone. Rows: a 60 m lane starting 600 m behind
    /// the player running away is in no list (the back pair refuses it) yet has a second-source point; 900 m behind running away
    /// has none (past 800 m it must approach); 900 m behind running toward the player has one (30 s approach); a lane that has a
    /// previous lane has none.
    #[test]
    fn an_unlinked_lane_start_is_a_second_source_point_27_37() {
        let (sim, _) = gather_sim([1000.0, 2600.0], [1000.0, 2660.0]);
        assert_eq!(sim.list_of(0), None, "600 m behind: in no list");
        assert!(!sim.point_exists(0));
        assert!(sim.second_point_exists(0), "unlinked start inside 800 m: kept");
        let (sim, _) = gather_sim([1000.0, 2900.0], [1000.0, 2960.0]);
        assert!(!sim.second_point_exists(0), "900 m away, driving away: dropped");
        let (sim, _) = gather_sim([1000.0, 2900.0], [1000.0, 2840.0]);
        assert!(sim.second_point_exists(0), "900 m away, driving toward the player: 30 s approach brings it inside 800 m");
    }

    /// RT-SPAWN-1213 (traffic-complete 27.43 B, 27.44): stock's spot-2 births sit on the START of lanes whose items are hidden
    /// (flag 0x800, never in the drivable group): the lane objects are gathered whatever the route planner thinks of them.
    /// Rows: the lane starting 728 m behind-left of the camera, no predecessor, running toward it, hidden and not MAIN, is a
    /// candidate with a second-source point (728 m < 800 m, any direction), and a rule spawn on it lands at s 0..4 m.
    #[test]
    fn a_hidden_lane_start_behind_left_is_a_second_source_birth_point_27_44() {
        let flags = eflag::HIDDEN | eflag::NO_PREDECESSOR | eflag::TO_MAIN | eflag::REVERSE;
        let g = one_lane_flags([430.0, 2454.0], [669.0, 2533.0], flags);
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let mut player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        player.parts[0].forward = [0.0, -1.0];
        let truck = ([1000.0, 2000.0], [0.0, -1.0]);
        sim.zones.update(truck, truck, 0.1);
        sim.refresh_candidates(&player);
        assert_eq!(sim.candidates.len(), 1, "a hidden lane outside the drivable group is a candidate");
        assert!(sim.second_point_exists(0), "unlinked start 728 m out: kept");
        let rule = crate::density::Rule { name: "r".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
        let mut density = Density::default();
        density.rules.push(rule);
        density.by_lane.insert("lane.a".into(), vec![0]);
        sim.set_density(density);
        sim.fill_done = true; // the timer birth, not the fill
        sim.birth_trace = true;
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..(40 * 30) {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        assert!(!sim.birth_log.is_empty(), "no birth on the hidden lane's start");
        for l in sim.birth_log.iter().take(1) {
            let s: f32 = l.split(" s ").nth(1).and_then(|r| r.split(' ').next()).and_then(|v| v.parse().ok()).unwrap();
            assert!(s <= 4.0, "first birth at the lane start (stock 0..4.6 m): {l}");
        }
    }

    /// RT-SPAWN-1213 (27.43 A, traffic-complete 10.5, 27.44): at world ready the fill runs once, n = G = 50 placements, through the
    /// same gates (G world-wide, each rule's own type limit): every type ends at or below its L from the first frame. Rows: the
    /// 50 placements are made in the first spawn tick, vehicles stand before any timer could fire (first re-arm is 1.3 s), the
    /// limit-1 truck rule holds exactly one truck, live never passes the pool, and later ticks do not fill again.
    #[test]
    fn the_start_fill_places_n_equals_g_once_under_the_same_gates_27_44() {
        let mut kinds = vec![Kind::sized(2.3, 2.3, 1.0, false); 12];
        kinds.extend(vec![Kind::sized(1.5, 7.0, 1.25, true); 4]);
        let mut sim = Sim::new(Arc::new(one_lane([1000.0, 2300.0], [1000.0, 2780.0])), Arc::new(SignalSet::default()), kinds, 16, None);
        let car = crate::density::Rule { name: "c".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
        let truck = crate::density::Rule { name: "t".into(), truck: true, vtype: "truck".into(), tags: String::new(), table: vec![[0.0, 1.0, 1.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
        let mut density = Density::default();
        density.rules.push(car);
        density.rules.push(truck);
        density.by_lane.insert("lane.a".into(), vec![0, 1]);
        sim.set_density(density);
        let mut player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        player.parts[0].forward = [0.0, -1.0];
        let mut out = [Pose::default(); MAX_VEHICLES];
        sim.step(0.1, &player, &mut out);
        assert_eq!(sim.stats.fill_attempts, 50, "n = G placements in the first spawn tick");
        let live = |t: u16| sim.cars.iter().filter(|c| c.alive && c.vtype == t).count();
        assert_eq!(live(1), 1, "the limit-1 truck rule holds one truck");
        assert!(live(0) >= 2 && live(0) + live(1) <= 16, "cars placed, never past the pool/G: {} cars", live(0));
        assert_eq!(sim.stats.fill_placed as usize, live(0) + live(1));
        for _ in 0..10 {
            sim.step(0.1, &player, &mut out);
        }
        assert_eq!(sim.stats.fill_attempts, 50, "the fill runs once");
    }

    /// The 1 s rebuild follows the heading: the lane 150 m behind has a point; after the player turns around it is 150 m ahead,
    /// in the front list inside 600 m and off the back volume: the point goes within 1 s, with no refresh by distance.
    #[test]
    fn the_points_follow_the_heading_every_second_27_36() {
        let mut sim = Sim::new(Arc::new(one_lane([1000.0, 2180.0], [1000.0, 2120.0])), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let rule = crate::density::Rule { name: "r".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
        let mut density = Density::default();
        density.rules.push(rule);
        density.by_lane.insert("lane.a".into(), vec![0]);
        sim.set_density(density);
        let mut player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        player.parts[0].forward = [0.0, -1.0];
        sim.step(0.1, &player, &mut out);
        assert_eq!(sim.rule_points[0][0].len(), 3, "behind: the gather point twice (27.61) and the unlinked-start point (27.37)");
        player.parts[0].forward = [0.0, 1.0];
        for _ in 0..12 {
            sim.step(0.1, &player, &mut out);
        }
        assert_eq!(sim.rule_points[0][0].len(), 1, "turned around: the lane is ahead, inside the cone: only the unlinked-start point stays (27.37)");
        assert!(sim.rule_points[0][0][0] & SECOND != 0);
    }
    #[test]
    fn the_birth_trace_prints_one_line_per_spawn_with_the_spec_fields_27_24() {
        let edge = wts_nav::Edge { first_point: 0, succ_start: 0, length: 1000.0, item: 7, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let graph = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 1, point_start: 0, point_count: 2 }].into(), points: vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0]].into(), edges: vec![edge].into(), ..Graph::default() };
        let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        sim.birth_trace = true;
        let player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        let truck = ([player.position[0], player.position[2]], player.parts[0].forward);
        sim.zones.update(truck, truck, 0.1);
        assert_eq!(sim.try_spawn_at_s(&player, 0, Some(100.0), Some(false), None), Spawn::Created);
        assert_eq!(sim.birth_log.len(), 1, "one line per successful spawn");
        let l = &sim.birth_log[0];
        for field in ["birth t 0.0:", "edge 0 ", "item 7 ", "P1/Q1 ", "len 1000.0 ", "s 100.0 ", "rule none ", "at 600.0,", " v ", "class car"] {
            assert!(l.contains(field), "missing {field:?} in {l}");
        }
        sim.birth_trace = false;
        sim.try_spawn_at_s(&player, 0, Some(400.0), Some(false), None);
        assert_eq!(sim.birth_log.len(), 1, "no line with the trace off");
    }

    #[test]
    #[ignore = "27.91 item 2: overtake timer unlinked (RT-OVT-LINK)"]
    fn the_held_up_timer_moves_once_per_tenth_of_a_second_and_recovers_to_its_start_27_11() {
        // p 0.5: T0 = 2.5 s. Vehicle 1 is the leader (not itself held up, so f = 1). Frames of 0.03 s: cycles end on frames 4, 7, 10 ...
        let mut sim = split_sim();
        sim.cars[0] = Car { alive: true, edge: 1, s: 100.0, age: 20.0, held_t: 2.5, ..NO_CAR };
        sim.cars[1] = Car { alive: true, edge: 1, s: 120.0, age: 20.0, ..NO_CAR };
        let lead = (20.0, CAR + 1);
        let frames = |sim: &mut Sim, n: usize, held: bool| {
            for _ in 0..n {
                let (ts, v_free) = if held { (2.0, 10.0) } else { (10.0, 10.0) };
                sim.held_update(0, lead, held, ts, v_free, 0.03);
            }
            sim.cars[0].held_t
        };
        assert!((frames(&mut sim, 3, true) - 2.5).abs() < 1e-6, "0.09 s: no cycle yet");
        assert!((frames(&mut sim, 1, true) - 2.4).abs() < 1e-5, "0.12 s: one cycle drains 0.1");
        assert!((frames(&mut sim, 3, true) - 2.3).abs() < 1e-5, "0.21 s: two cycles");
        // Not held up: +0.1 per cycle up to T0.
        assert!((frames(&mut sim, 4, false) - 2.4).abs() < 1e-5, "one cycle back");
        assert!((frames(&mut sim, 30, false) - 2.5).abs() < 1e-6, "capped at T0");
    }

    #[test]
    fn a_follower_still_on_the_lane_before_the_target_lane_blocks_the_change_24_2() {
        // Vehicle 0 at the start of edge 2 (P 1 of item 8); vehicle 1 3 m before the end of edge 1, which continues into edge 3.
        // The follower search B continues into the lane before the target lane and must find it (traffic-c9: an overlap at
        // (-96087, 12152) came from a change made in front of a follower there).
        let mut sim = split_sim();
        sim.cars[0] = Car { edge: 2, s: 1.0, path: [NONE; PATH], path_len: 0, position: [1501.0, 0.0, 2000.0], ..sim.cars[0] };
        sim.cars[1] = Car { alive: true, edge: 1, s: 997.0, speed: 20.0, age: 20.0, path: { let mut p = [NONE; PATH]; p[0] = 3; p }, path_len: 1, position: [1497.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..30 {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        assert_eq!((sim.stats.lane_changes, sim.cars[0].edge), (0, 2), "blocked by the vehicle behind on the lane before");
    }

    #[test]
    fn a_vehicle_alongside_on_the_target_lane_holds_the_change_until_it_clears_24_2() {
        let mut sim = split_sim();
        sim.cars[1] = Car { alive: true, edge: 1, s: 700.0, speed: 20.0, age: 20.0, position: [1200.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..30 {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        assert_eq!((sim.stats.lane_changes, sim.cars[0].edge), (0, 0), "blocked by the vehicle beside it");
    }
    /// The two-lane road of `two_lane_split` where the left lane (edge 0) has no next lane and the right lane continues.
    fn left_lane_ends() -> Sim {
        let mut g = two_lane_split();
        let mut edges = g.edges.to_vec();
        edges[0].succ_count = 0;
        g.edges = edges.into();
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        sim.cars[0] = Car { alive: true, edge: 0, s: 700.0, speed: 20.0, age: 20.0, position: [1200.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim
    }

    #[test]
    fn a_lane_with_no_path_while_its_sibling_has_one_forces_a_change_toward_the_sibling_6_11() {
        let mut sim = left_lane_ends();
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..(30 * 6) {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        assert_eq!((sim.stats.lane_changes, sim.cars[0].edge), (1, 1), "moved to the right lane, which continues");
        assert!(sim.cars[0].path_len > 0 && sim.cars[0].route_sib == NONE, "and plans on from there");
    }

    /// Three one-lane road pieces in a row (60 + 300 + 250 m, items 1 to 3) that make one chain lane, then a prefab-free dead end.
    fn three_piece_chain() -> Sim {
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, item: u32, length: f32| wts_nav::Edge { first_point, succ_start, length, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let edges = vec![mk(0, 0, 1, 1, 60.0), mk(2, 1, 1, 2, 300.0), mk(4, 2, 0, 3, 250.0)];
        let pts: Vec<[f32; 3]> = [(0.0, 60.0), (60.0, 360.0), (360.0, 610.0)].iter().flat_map(|&(a, b)| [[a, 0.0, 2000.0], [b, 0.0, 2000.0]]).collect();
        let g = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 3, point_start: 0, point_count: 6 }].into(), points: pts.into(), edges: edges.into(), succ: vec![1u32, 2].into(), ..Graph::default() };
        let sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        for e in 0..3 {
            sim.urban_lane[e].store(2, std::sync::atomic::Ordering::Relaxed);
        }
        sim
    }

    #[test]
    fn the_500_m_and_100_m_gate_uses_the_chain_length_and_the_position_along_the_chain_27_12_rule_1_27_19() {
        // Oracle rows (stock: lane = chain, length 610 m, position accumulated over the pieces), bit 20 set on every piece.
        let sim = three_piece_chain();
        let rows = [(0, 10.0, true), (0, 50.0, true), (1, 100.0, true), (2, 140.0, true), (2, 150.0, true), (2, 160.0, false), (2, 240.0, false)];
        for (edge, s, want) in rows {
            assert_eq!(sim.rule1_applies(edge, s), want, "edge {edge} at {s} m ({:.0} m from the chain end)", 610.0 - sim.chains.offset(edge) - s);
        }
        assert_eq!(sim.chains.total(1), 610.0);
    }


    #[test]
    fn the_record_look_ahead_is_500_m_longer_on_a_lane_with_the_urban_bit_clear_27_15() {
        // Own lanes (item 1, 100 m: edges 0 and 1) run through prefab lanes 4 and 5 (70 m) onto the chain of item 2 (edges 2 and 3, 600 m),
        // whose lane 2 ends at a short dead end (edge 6) and lane 3 goes on (edge 7). The record needs the item-2 tail: 100 + 70 m ahead is over
        // the urban look-ahead (160 m) but under the rural one (660 m).
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, item: u32, lane: i16, length: f32, k: u8| wts_nav::Edge { first_point, succ_start, length, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count, kind: k, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let (r, p) = (kind::ROAD, kind::PREFAB);
        let edges = vec![mk(0, 0, 1, 1, 0, 100.0, r), mk(2, 1, 1, 1, 1, 100.0, r), mk(4, 2, 1, 2, 0, 600.0, r), mk(6, 3, 1, 2, 1, 600.0, r), mk(8, 4, 1, 10, 0, 70.0, p), mk(10, 5, 1, 10, 1, 70.0, p), mk(12, 0, 0, 20, 0, 50.0, p), mk(14, 6, 1, 30, 0, 600.0, p), mk(16, 0, 0, 40, 0, 400.0, r)];
        let lane_z = [0.0, 4.0, 0.0, 4.0, 0.0, 4.0, 0.0, 0.0, 0.0];
        let pts: Vec<[f32; 3]> = lane_z.iter().flat_map(|&z| [[0.0, 0.0, 2000.0 + z], [50.0, 0.0, 2000.0 + z]]).collect();
        let g = Arc::new(Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 9, point_start: 0, point_count: 18 }].into(), points: pts.into(), edges: edges.into(), succ: vec![4u32, 5, 6, 7, 2, 3, 8].into(), ..Graph::default() });
        let record = |urban: bool| {
            let mut sim = Sim::new(g.clone(), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
            sim.urban_lane[0].store(1 + u8::from(urban), std::sync::atomic::Ordering::Relaxed);
            let mut path = [NONE; PATH];
            (path[0], path[1]) = (4, 2);
            sim.cars[0] = Car { alive: true, edge: 0, s: 0.0, speed: 13.9, age: 20.0, path, path_len: 2, position: [0.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            sim.plan(0);
            sim.cars[0].route_sib
        };
        assert_eq!(record(true), NONE, "urban lane: 160 m look-ahead ends inside the prefab, no record");
        assert_eq!(record(false), 3, "urban bit clear: 660 m reaches the item-2 chain, whose sibling goes on");
    }

    /// Two parallel lanes of two road pieces each (item 1 then item 2, 100 + 300 m), no prefab: lane 0 is edges 0 and 2, lane 1 edges 1 and 3.
    fn parallel_chains() -> Arc<Graph> {
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, item: u32, lane: i16, length: f32| wts_nav::Edge { first_point, succ_start, length, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let edges = vec![mk(0, 0, 1, 1, 0, 100.0), mk(2, 1, 1, 1, 1, 100.0), mk(4, 2, 0, 2, 0, 300.0), mk(6, 2, 0, 2, 1, 300.0)];
        let pts: Vec<[f32; 3]> = [(0.0, 0.0, 100.0), (1.0, 4.0, 100.0), (2.0, 0.0, 400.0), (3.0, 4.0, 400.0)].iter().flat_map(|&(_, z, x1)| [[x1 - 100.0, 0.0, 2000.0 + z], [x1, 0.0, 2000.0 + z]]).collect();
        Arc::new(Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 4, point_start: 0, point_count: 8 }].into(), points: pts.into(), edges: edges.into(), succ: vec![2u32, 3].into(), ..Graph::default() })
    }

    #[test]
    fn a_record_ends_when_the_vehicle_is_on_any_piece_of_the_record_lane_chain_27_19() {
        // The record lane is the last piece (edge 3) of the sibling chain (edges 1 and 3), the tail's chain is edges 0 and 2. A car on edge 1,
        // a non-last piece of the record lane's chain, is in the record lane: the record goes (before the fix only a car on edge 3 matched).
        let mut sim = Sim::new(parallel_chains(), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        let mut path = [NONE; PATH];
        path[0] = 2;
        sim.cars[0] = Car { alive: true, edge: 1, s: 10.0, speed: 13.9, age: 20.0, path, path_len: 1, route_sib: 3, sib_for: 2, position: [10.0, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim.plan(0);
        assert_eq!(sim.cars[0].route_sib, NONE);
    }

    #[test]
    fn a_plain_two_lane_road_writes_no_record() {
        // Both lanes of the chain run on alike (dead ends at the same distance, no prefab with different exits): no record, whatever the seed.
        for seed in 1..40u32 {
            let mut sim = Sim::new(parallel_chains(), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
            sim.cars[0] = Car { alive: true, edge: 0, s: 10.0, speed: 13.9, age: 20.0, route_seed: seed.wrapping_mul(2654435761), position: [10.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
            sim.plan(0);
            assert_eq!(sim.cars[0].route_sib, NONE, "seed {seed}");
        }
    }

    #[test]
    fn the_planner_never_picks_a_next_lane_that_dead_ends_within_250_m_when_another_does_not_6_11a() {
        // Edge 0 continues into edge 1 (ends at once) and edge 2 (goes on): across seeds the plan always takes edge 2.
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, item: u32, length: f32| wts_nav::Edge { first_point, succ_start, length, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let edges = vec![mk(0, 0, 2, 1, 100.0), mk(2, 2, 0, 2, 60.0), mk(4, 2, 1, 3, 400.0), mk(6, 3, 0, 4, 400.0)];
        let points = vec![[0.0, 0.0, 0.0]; 8];
        let g = Arc::new(Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 4, point_start: 0, point_count: 8 }].into(), points: points.into(), edges: edges.into(), succ: vec![1u32, 2, 3].into(), ..Graph::default() });
        for seed in 1..64u32 {
            let mut sim = Sim::new(g.clone(), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
            sim.cars[0] = Car { alive: true, edge: 0, route_seed: seed.wrapping_mul(2654435761), ..NO_CAR };
            sim.plan(0);
            assert_eq!(sim.cars[0].path[0], 2, "seed {seed}");
        }
    }

    /// HOLD-68 (traffic-c20): two lanes merge into one (edges 0 and 1 into edge 3); both feed a mode 3 conflict object. Edge 0 has the higher class,
    /// so the arbiter (traffic-complete 22.5) makes B on edge 1 wait. B is nearer the merge point, and a rule of ours made A follow whoever is nearer
    /// to the merge: A waited behind B while B waited for A, a hold with nobody moving (68.6 s at Barstow). Stock follows only along its own path;
    /// the object decides the merge (22.13, 9.2).
    #[test]
    fn the_winner_of_a_conflict_object_is_not_held_by_the_loser_that_is_nearer_the_merge_hold_68() {
        let mut sim = Sim::new(Arc::new(two_lane_split()), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 0, None);
        let map = crate::conflict::ConflictMap::from_objects(4, &[(3, &[(0, 995.0, 10.0, 2), (1, 998.0, 10.0, 0)])]);
        sim.set_conflicts(Some(Arc::new(map)));
        let mut path = [NONE; PATH];
        path[0] = 3;
        sim.cars[0] = Car { alive: true, edge: 0, s: 992.0, speed: 0.0, age: 20.0, path, path_len: 1, position: [1492.0, 0.0, 2000.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim.cars[1] = Car { alive: true, edge: 1, s: 994.8, speed: 0.0, age: 20.0, path, path_len: 1, position: [1494.8, 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        let player = Player { position: [1200.0, 0.0, 1500.0], ..Player::default() };
        let mut out = [Pose::default(); MAX_VEHICLES];
        for _ in 0..(30 * 20) {
            sim.step(1.0 / 30.0, &player, &mut out);
        }
        let a_went = sim.cars[0].edge != 0 || sim.cars[0].s > 996.0;
        assert!(a_went, "the winner A drove on within 20 s: edge {} s {:.1} v {:.2}", sim.cars[0].edge, sim.cars[0].s, sim.cars[0].speed);
    }

    /// 27.52: the gather volume turns with each owner's full stored orientation (2.2 [code]), so the stock cab camera's pitch
    /// (about -3 deg) widens the front volume on its left diagonal, and the settled truck heading moves its right diagonal.
    /// Rows (stock ATS 1.62, rt-spawn-1213c, `memwatch zones` origins and quaternions, `rules --points`): spot a, truck heading
    /// -0.0007: points at (-95189, 12158) (item 190049, slid, 615 m) and (-96177, 12127) (item 193337, 605 m); the same spot
    /// re-teleported, heading +0.0019: (-96177, 12127) only. Skips without the game install.
    #[test]
    fn the_gather_volume_follows_the_owners_measured_orientation_27_52() {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Some(graph) = wts_nav::cache::path_for(std::path::Path::new(&game)).ok().and_then(|p| wts_nav::cache::load(&p).ok()) else { eprintln!("SKIP: no lane graph cache for the game install (set WTS_GAME)"); return };
        let graph = Arc::new(graph);
        let mut sim = Sim::new(graph.clone(), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let east = [-95189.0, 12158.0];
        let west = [-96177.0, 12127.0];
        // (spot, camera origin, camera quat, truck origin, truck quat, heading, [(point, stock lists it)])
        let rows = [
            ("a1", [-95700.406, 12498.895], [0.999_655, -0.026_268, -0.000_344, 0.000_086], [-95700.001, 12500.329], [1.0, -0.000_182, -0.000_341, 0.000_191], -0.0007f64, [(east, true), (west, true)]),
            ("a2", [-95700.398, 12498.868], [0.999_655, -0.026_269, 0.000_96, 0.000_13], [-95699.99, 12500.301], [0.999_999, -0.000_184, 0.000_963, 0.000_21], 0.0019, [(east, false), (west, true)]),
        ];
        let mut got = Vec::new();
        for (name, cam, cq, truck, tq, h, want) in rows {
            let fwd = crate::pose::forward_of(h.to_degrees());
            let mut player = Player { position: [truck[0], 0.0, truck[1]], ..Player::default() };
            player.parts[0].forward = fwd;
            sim.zones.update((cam, fwd), (truck, fwd), 0.1);
            sim.zones.tilt = [Some(cq), Some(tq)];
            sim.candidates_at = [f64::NAN; 2];
            sim.refresh_candidates(&player);
            for (p, listed) in want {
                let ours = (0..sim.candidates.len()).any(|ci| {
                    let (q, _) = at(&graph, sim.candidates[ci], sim.spawn_spot(sim.candidates[ci], sim.list_of(ci) == Some(true)));
                    (q[0] - p[0]).hypot(q[2] - p[1]) < 15.0 && sim.point_exists(ci)
                });
                got.push((name, p, ours, listed));
            }
        }
        assert!(got.iter().all(|(_, _, ours, listed)| ours == listed), "(spot, point, ours, stock): {got:?}");
    }

    /// The points at the X place (prefab 2k013 item 298266 node 0; the neighbour 298234 makes no point of its own there, 27.76 item 3), as (item, direction
    /// z sign, lane edge, lane offset, lane length), sorted. Skips (None) without the game install.
    fn x_place_points() -> Option<Vec<(usize, f32, u32, f32, f32)>> {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let graph = wts_nav::cache::path_for(std::path::Path::new(&game)).ok().and_then(|p| wts_nav::cache::load(&p).ok());
        let Some(graph) = graph else { eprintln!("SKIP: no lane graph cache for the game install (set WTS_GAME)"); return None };
        let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        sim.build_prefab([-95700.0, 12500.0]);
        let x = [-95877.3, 12362.0];
        let mut out = Vec::new();
        for (it, pt) in sim.prefab.points.iter().filter(|(it, pt)| sim.prefab.items[*it].graph_item == 298_266 && (pt.pos[0] - x[0]).hypot(pt.pos[1] - x[1]) < 10.0) {
            for (l, len) in pt.lanes.iter().zip(&pt.lane_len) {
                out.push((*it, pt.dir[1].signum(), l.0, l.1, *len));
            }
        }
        Some(out)
    }

    /// 27.76 items 1, 2, 3 and 5 (RT-X-CHAINS-IMPL): stock's five X parts are chains (a fork or a merge ends one), and a point holds the parts of its whole
    /// linked-prefab cluster. 3-lane record: 44.9 (228021 chain, starts on the line), 27.5 (227482 of the neighbour item, ends on the line; kept
    /// because its successor, the 44.9 m chain, is a part of the same cluster) and 38.7 (228031 chain). 2-lane record: 30.0 (227487-227481 of the neighbour
    /// item). All from the one candidate of 298266 (no 298234 point). Lengths are 1-decimal sums of sampled curves, so 0.15 m. Skips without the game install.
    #[test]
    fn the_x_place_holds_stock_s_chains_of_the_whole_cluster_27_76() {
        let Some(p) = x_place_points() else { return };
        let mut a: Vec<f32> = p.iter().filter(|r| r.1 > 0.0).map(|r| r.4).collect();
        let mut b: Vec<f32> = p.iter().filter(|r| r.1 < 0.0).map(|r| r.4).collect();
        a.sort_by(f32::total_cmp);
        b.sort_by(f32::total_cmp);
        let close = |a: &[f32], b: &[f32]| a.len() == b.len() && a.iter().zip(b).all(|(p, q)| (p - q).abs() <= 0.15);
        assert!(close(&a, &[27.5, 38.7, 44.9]), "3-lane record: ours {a:?}, all {p:?}");
        assert!(b.iter().any(|l| (l - 30.0).abs() <= 0.15), "2-lane record holds the 30.0 m chain: ours {b:?}, all {p:?}");
    }

    /// 27.77 items 1 to 3 (RT-X-KEEP15-R4): the 2-lane record also holds the 44.8 m end lane, the 228037-228038-228026-228042 chain (crossed at its last
    /// 4 mm, rest 0.004 m), not the 228024 chain. Its one successor is the 30.0 m chain 227487-227481, so the 15 m rule keeps it (0.004 + 30.0 > 15).
    /// By edge ids: the record holds exactly the 30.0 m chain (head 227487, offset 0) and the 44.8 m chain (crossed in its last curve 228042).
    #[test]
    fn the_x_place_two_lane_record_keeps_its_44_8_end_lane_27_77() {
        let Some(p) = x_place_points() else { return };
        let mut b: Vec<(u32, f32)> = p.iter().filter(|r| r.1 < 0.0).map(|r| (r.2, r.4)).collect();
        b.sort_by(|a, c| a.1.total_cmp(&c.1));
        assert!(b.len() == 2 && b[0].0 == 227_487 && (b[0].1 - 30.0).abs() <= 0.15 && b[1].0 == 228_042 && (b[1].1 - 44.8).abs() <= 0.15, "2-lane record (edge, length): ours {b:?}");
    }

    /// 27.55: stock's prefab spawn point sits on the prefab item's own map node (2.2 other lane items: node 0, or the farthest later
    /// node inside remove_max), not on a lane end. Real map item at spot a: the prefab whose node 0 is (-95799.0, 12418.1). Its
    /// points must include one on that node (within 0.5 m), that holds the 59.0 m entry lane.
    /// Skips without the game install.
    #[test]
    fn a_prefab_point_sits_on_the_items_real_node_0_at_spot_a_27_55() {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Some(graph) = wts_nav::cache::path_for(std::path::Path::new(&game)).ok().and_then(|p| wts_nav::cache::load(&p).ok()) else { eprintln!("SKIP: no lane graph cache for the game install (set WTS_GAME)"); return };
        let graph = Arc::new(graph);
        let mut sim = Sim::new(graph.clone(), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        sim.build_prefab([-95700.0, 12500.0]);
        let node0 = [-95799.0, 12418.1];
        let at_node: Vec<_> = sim.prefab.points.iter().filter(|(_, pt)| (pt.pos[0] - node0[0]).hypot(pt.pos[1] - node0[1]) < 0.5).collect();
        assert!(!at_node.is_empty(), "no prefab point within 0.5 m of node 0 {node0:?}; points within 150 m of it: {:?}", sim.prefab.points.iter().filter(|(_, pt)| (pt.pos[0] - node0[0]).hypot(pt.pos[1] - node0[1]) < 150.0).map(|(_, pt)| (pt.pos, pt.lanes.len())).collect::<Vec<_>>());
        assert!(at_node.iter().any(|(_, pt)| pt.lanes.iter().any(|&(e, _)| (graph.edges[e as usize].length - 59.0).abs() < 0.5)), "the 59.0 m entry lane is in the point");
        // Stock lists three lanes here of 59.0, 56.8 and 57.0 m (27.55 item 3): the last two are chains of a 1.7 / 1.1 m, an 11.2 / 15.7 m and
        // a 43.9 / 40.3 m curve (27.56).
        let mut lens: Vec<f32> = at_node.iter().flat_map(|(_, pt)| pt.lane_len.iter().copied()).collect();
        lens.sort_by(f32::total_cmp);
        let want = [56.8, 57.0, 59.0];
        assert!(lens.len() == 3 && lens.iter().zip(want).all(|(a, b)| (a - b).abs() <= 0.2), "lane lengths at node 0: {lens:?}, stock {want:?}");
    }

    /// 27.70 item 5 / 27.86: stock's stored order at this node is array[0], [1], [2] = the outer 59.0 m part, the 56.8 m chain, the 57.0 m chain (the heavy
    /// draw takes the last). 27.86 gives it by the lanes' index nibbles, fed from the .ppd node slots (27.93 item 2; the graph cache carries them).
    #[test]
    #[ignore = "RT-ROADWORD-FIELDS: node 0 of this item joins roads, where stock takes the road lane word (27.93 item 3) and ours keeps the slot nibble OFF; with the slot feed on at this node the order matches"]
    fn a_prefab_point_at_spot_a_keeps_stock_lane_order_27_86() {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Some(graph) = wts_nav::cache::path_for(std::path::Path::new(&game)).ok().and_then(|p| wts_nav::cache::load(&p).ok()) else { eprintln!("SKIP: no lane graph cache"); return };
        let mut sim = Sim::new(Arc::new(graph), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        sim.build_prefab([-95700.0, 12500.0]);
        let node0 = [-95799.0, 12418.1];
        let three = sim.prefab.points.iter().find(|(_, pt)| (pt.pos[0] - node0[0]).hypot(pt.pos[1] - node0[1]) < 0.5 && pt.lane_len.len() == 3).expect("the 3-lane point");
        let want_order = [59.0, 56.8, 57.0];
        assert!(three.1.lane_len.iter().zip(want_order).all(|(a, b)| (a - b).abs() <= 0.2), "lane order at node 0 {:?}, stock {want_order:?}", three.1.lane_len);
    }

    /// 27.49 items 1 and 2: the gather bound of a road item is the box the map file stores (ten f32, the kdop), not the lane
    /// polylines plus a margin. Real map item (usa; nodes (-95138.9, 12154.5) to (-95373.7, 12194.1), 238.1 m) at the three
    /// stock spots, level camera at the truck + (-0.4, -1.45), heading 0: the stored box (z pads -14.8 / +12.5 m) meets the front
    /// volume at the ring spot and at spot c and misses it at spot a (level, heading 0; stock at a gathers it only when the truck settles
    /// turned right, 27.52).
    /// Skips without the game install.
    #[test]
    fn the_stored_item_box_decides_the_gather_27_49() {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Some(graph) = wts_nav::cache::path_for(std::path::Path::new(&game)).ok().and_then(|p| wts_nav::cache::load(&p).ok()) else { eprintln!("SKIP: no lane graph cache for the game install (set WTS_GAME)"); return };
        let graph = Arc::new(graph);
        let near = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) < 10.0;
        let item = (0..graph.edges.len() as u32)
            .find(|&e| {
                let ed = &graph.edges[e as usize];
                let (n, last) = (graph.point(e, 0), graph.point(e, ed.point_count as usize - 1));
                ed.kind == kind::ROAD && (ed.length - 238.1).abs() < 6.0 && ((near([n[0], n[2]], [-95138.9, 12154.5]) && near([last[0], last[2]], [-95373.7, 12194.1])) || (near([n[0], n[2]], [-95373.7, 12194.1]) && near([last[0], last[2]], [-95138.9, 12154.5])))
            })
            .map(|e| graph.edges[e as usize].item)
            .expect("the 238.1 m road item is in the graph");
        // The stored box is wider than the node extents by the stock pads (27.49 item 2): z -14.8 / +12.5 m.
        let k = graph.items[item as usize].kdop;
        assert!((k[2] - (12154.5 - 14.8)).abs() < 1.0 && (k[7] - (12194.1 + 12.5)).abs() < 1.0, "stored z box {} .. {}", k[2], k[7]);
        let mut sim = Sim::new(graph.clone(), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let mut listed = Vec::new();
        for (name, truck, want) in [("ring", [-95820.0, 12720.0], true), ("c", [-95500.0, 12760.0], true), ("a", [-95700.0, 12500.0], false)] {
            sim.candidates_at = [f64::NAN; 2];
            let mut player = Player { position: [truck[0], 0.0, truck[1]], ..Player::default() };
            player.parts[0].forward = [0.0, -1.0];
            sim.zones.update(([truck[0] - 0.4, truck[1] - 1.45], [0.0, -1.0]), (truck, [0.0, -1.0]), 0.1);
            sim.refresh_candidates(&player);
            let lists: Vec<Option<bool>> = (0..sim.candidates.len()).filter(|&ci| graph.edges[sim.candidates[ci] as usize].item == item).map(|ci| sim.list_of(ci)).collect();
            assert!(!lists.is_empty(), "{name}: the item is a candidate");
            let ci = (0..sim.candidates.len()).find(|&ci| graph.edges[sim.candidates[ci] as usize].item == item).unwrap();
            assert_eq!(Some(sim.cand_bound[ci]), graph.items[item as usize].horizontal_bound(), "{name}: the gather bound is the stored box, not the lane polylines plus a margin");
            listed.push((name, lists[0].is_some(), want));
        }
        for (name, got, want) in &listed {
            assert_eq!(got, want, "{name}: item gathered {got}, stock {want}; all {listed:?}");
        }
    }

    /// 27.66 item 5 fixture: a prefab lane of two 30 m curves (edges 0 and 1, chained) with a registered point at lane offset
    /// `lane_s`, and a road lane (edge 2, item 1, its own candidate point) far off. Rule 0 carries both; a ready prepared vehicle
    /// is in the cache when `ready`. Registered keys: [prefab point, road candidate].
    fn stale_chain_sim(lane_s: f32, ready: bool) -> Sim {
        let mk = |first_point: u32, item: u32, kind: u8, length: f32| wts_nav::Edge { first_point, succ_start: 0, length, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0, 0] };
        let edges = vec![mk(0, 0, kind::PREFAB, 30.0), mk(2, 0, kind::PREFAB, 30.0), mk(4, 1, kind::ROAD, 60.0)];
        let points = vec![[1000.0, 0.0, 1300.0], [1000.0, 0.0, 1270.0], [1000.0, 0.0, 1270.0], [1000.0, 0.0, 1240.0], [1400.0, 0.0, 1300.0], [1400.0, 0.0, 1240.0]];
        let g = Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 3, point_start: 0, point_count: 6 }].into(), points: points.into(), edges: edges.into(), names: vec!["lane.a".to_string(); 3].into(), ..Graph::default() };
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let rule = crate::density::Rule { name: "r".into(), truck: false, vtype: "car".into(), tags: String::new(), table: vec![[0.0, 1.0, 40.0]], lanes: [1.0, 0.0, 0.0], exclusive: false, ranged: false };
        let mut density = Density::default();
        density.rules.push(rule);
        sim.set_density(density);
        let chain = (vec![(0u32, 0.0f32), (1, 30.0)], 60.0f32);
        sim.prefab.chains.insert(0, chain.clone());
        sim.prefab.chains.insert(1, chain);
        sim.prefab.lane_rules.insert(0, 1);
        sim.prefab.points.push((0, crate::prefab_points::PPoint { node: 0, pos: [1000.0, 1300.0], dir: [0.0, -1.0], lanes: vec![(0, lane_s)], lane_len: vec![60.0], unlinked: false }));
        sim.candidates = vec![2, 0]; // the road lane, and the prefab lane a pending record outlives the 6.4 lane check with
        sim.slots[2] = (1, 1);
        sim.cand_rules = vec![1, 1];
        sim.cand_bound = vec![[0.0; 8]; 2];
        sim.rule_points[0][0] = vec![PREFAB, 0];
        if ready {
            sim.prepared.entries.push(crate::spawn_check::Prepared { rule: 0, region: 0, ready: true, age: 5.0, polls: 0 });
        }
        sim.fill_active = true; // the zone keep test is not what these rows are about
        sim
    }

    /// 27.66 item 5, RT-BIRTH-STALE-CHAIN: a prefab attempt that returns early (model not ready) must not leave its chain for the
    /// next call: the road attempt after it is born on its own item (edge 2), not on the prefab lane's curves.
    #[test]
    fn a_road_attempt_after_an_early_return_prefab_attempt_is_born_on_its_own_item_27_66() {
        use crate::timers::Attempt;
        let mut sim = stale_chain_sim(10.0, false);
        let player = Player::default();
        let density = sim.density.take().unwrap();
        let rule = &density.rules[0];
        assert_eq!(sim.attempt_point(&player, 0, rule, 1, 0, 0, 50), Attempt::ModelNotReady, "the prefab attempt ends early");
        sim.prepared.entries.clear();
        sim.prepared.entries.push(crate::spawn_check::Prepared { rule: 0, region: 0, ready: true, age: 5.0, polls: 0 });
        assert_eq!(sim.attempt_point(&player, 0, rule, 1, 1, 0, 50), Attempt::Create, "the road attempt creates");
        let born: Vec<u32> = sim.cars.iter().filter(|c| c.alive).map(|c| c.edge).collect();
        assert_eq!(born, vec![2], "born on the road item's own lane, not on a curve of the prefab chain");
    }

    /// 27.66 item 5: a retry-class prefab attempt keeps its chain on the pending record, and the retry runs along the whole 60 m
    /// lane: offset 40 is on the second curve (edge 1, s 10). With no chain the retry saw the first curve only (edge 0, s 30).
    #[test]
    fn a_pending_retry_of_a_prefab_lane_uses_the_full_chain_27_66() {
        use crate::timers::Attempt;
        let mut sim = stale_chain_sim(40.0, true);
        let player = Player::default();
        let density = sim.density.take().unwrap();
        let rule = &density.rules[0];
        sim.fill_active = false; // zones empty: the keep test refuses, a retry-class result
        assert_eq!(sim.attempt_point(&player, 0, rule, 1, 0, 0, 50), Attempt::Fail);
        assert_eq!(sim.pending.records.len(), 1, "a retry-class result opens a record");
        assert_eq!(sim.pending.records[0].chain.as_ref().map(|c| c.1), Some(60.0), "the record carries the chain");
        sim.fill_active = true;
        sim.run_pending(&player, &density, 50, 50);
        let born: Vec<(u32, i32)> = sim.cars.iter().filter(|c| c.alive).map(|c| (c.edge, c.s.round() as i32)).collect();
        assert_eq!(born, vec![(1, 10)], "offset 40 of the 60 m lane is edge 1 at 10 m");
        assert!(sim.pending.records.is_empty());
    }
}
