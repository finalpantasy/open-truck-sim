//! Trains: AI traffic on rail lanes, stop spots and level crossings.
//!
//! Behavior spec: `train-spawning.md` and `world-content-2.md` section 20.4 (private, `A:/dev/wts-re/specs`).
//! Read here from the game's data: the rail lanes (the navigation graph: `Road` items whose look has a
//! `traffic_lane.rail.train*` lane, and the prefab curves that continue them through crossings and
//! switches), the Traffic Area items with a `train_stop_*` rule, the `Trajectory` items whose access rule is
//! `train_only`, the crossing prefabs and their semaphore profile (`barrier_distance`, four distances and the
//! minimum delay, `state_anim`).
//!
//! What is stock data (names are the data's): spawn distances and despawn distances (`traffic_data.sii`),
//! the density frequency 0.015 with a count limit of one live train per vehicle type, the locomotive's
//! `max_speed`, the stop seconds of `train_stop_v/s/l/f`, the crossing distances.
//!
//! What is not known and is ours (open: reader question NG-5) (each constant below says "waiting on RE"): the acceleration and
//! braking of a train, where exactly a train stops in a stop area, the two global factors of the spawn timer,
//! where a train starts to sound its horn before a crossing, and the order in which the four crossing
//! distances apply (the spec's reading is used, see [`next_gate`]).
//!
//! [`TrainSim::step`] allocates nothing once the buffers have grown to their working size.

use std::collections::HashMap;

use anyhow::Result;
use glam::{DVec3, Quat, Vec3};
use wts_formats::defs::WorldDefs;
use wts_formats::map::ItemData;
use wts_formats::map::kdop::node_position;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_nav::{Graph, kind, link};
use wts_world::map::{self, MapIndex};
use wts_world::rail::Kind as RailKind;

/// Trains kept at most (the spec's count limit is one per vehicle type: cargo and passenger share `train`,
/// electric lines count apart).
pub const MAX_TRAINS: usize = 3;
/// A train appears at least this far ahead of the player, or this far behind (`traffic_data.sii`), meters.
pub const SPAWN_AHEAD_NEAR: f64 = 600.0;
pub const SPAWN_BEHIND_NEAR: f64 = 200.0;
/// How far past the near limits a spawn point may lie (ours: the data gives only the near limit), meters.
pub const SPAWN_RING_WIDTH: f64 = 200.0;
/// A train is taken out when none of it is within this far ahead or this far behind the player (`traffic_data.sii`).
pub const DESPAWN_AHEAD: f64 = 800.0;
pub const DESPAWN_BEHIND: f64 = 250.0;
/// `s_train_crg` / `s_train_p` / `s_train_w` density frequency (`traffic_rules_spawn.sui`).
pub const FREQUENCY: f64 = 0.015;
/// The spawn timer is `lerp(P_LO, P_HI, u) / (FREQUENCY x TIMER_SCALE)` seconds. `P_LO` and `P_HI` were
/// measured in a live stock run for the road traffic rules (`runtime-measured.md`); that they are the same for
/// trains is waiting on RE.
pub const TIMER_P_LO: f64 = 0.5;
pub const TIMER_P_HI: f64 = 1.5;
/// The global multiplier `M`, the density setting `D` and the per-rule scale `K` of the timer: waiting on RE, taken as 1.
pub const TIMER_SCALE: f64 = 1.0;
/// A train starts to speed up at this rate, m/s2: waiting on RE (ours).
pub const ACCEL: f64 = 0.5;
/// A train slows at this rate when it has to stop, m/s2: waiting on RE (ours; the vehicle type's deceleration limit is 3.0).
pub const BRAKE: f64 = 1.0;
/// A train stops with its front this far before the first point of a stop area: waiting on RE (which part of the
/// train is held at a stop spot, and where, is not read from code).
pub const STOP_FRONT_MARGIN: f64 = 2.0;
/// The horn sounds from this far before a crossing: waiting on RE (the `rail_cross` rule turns `horn_on` on for
/// the prefab, the distance at which it starts is not known). Only used for the flag [`Train::horn`]; no sound is played.
pub const HORN_START_M: f64 = 300.0;
/// Lane ends closer than this are one track continuing (the navigation graph's strict link distance), meters.
pub const JOIN_M: f64 = 2.25;
/// The path is planned this far ahead of the front, meters (a crossing reacts at 550 m).
const LOOKAHEAD: f64 = 900.0;
/// Behind the rear of a train the path is kept this far, meters.
const KEEP_BEHIND: f64 = 60.0;
/// A train that has not moved for this long is taken out, seconds, unless it stands at a stop spot.
const STUCK_S: f64 = 150.0;
/// `crossing_distance_min` of the train rules, 450 m [data]: a spawn point closer than this to a crossing ahead moves back
/// along the track (traffic-complete 3.7).
pub const CROSSING_DISTANCE_MIN: f64 = 450.0;
/// Length of the crossing gate animations (`rr_l1_l_dwn.pma`, `rr_l1_l_up.pma`: 181 frames at 24 per second), seconds.
pub const GATE_ANIM_S: f64 = 7.5;

/// Which trains a lane makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spawns {
    /// `traffic_lane.rail.train.cargo` and `.cargo_low`.
    Cargo,
    Passenger,
    /// Plain `traffic_lane.rail.train`: cargo and passenger rules, equal chance.
    Both,
    Wire,
}

/// What the spawn timer asks the caller to build.
#[derive(Clone, Copy, Debug)]
pub struct SpawnRequest {
    pub edge: u32,
    pub passenger: bool,
    pub wire: bool,
    pub seed: u64,
}

/// A point of the lane graph or of a trajectory, by edge id: ids from `graph.edges.len()` up are trajectories.
type EdgeId = u32;

#[derive(Clone, Copy, Debug)]
struct PathEdge {
    id: EdgeId,
    /// Distance from the path's origin to the edge's first point, meters.
    start: f64,
    len: f64,
}

/// A rail lane's end points and what spawns on it.
#[derive(Clone, Copy, Debug)]
struct RailEdge {
    id: u32,
    spawns: Spawns,
}

/// A Traffic Area with a `train_stop_*` rule.
#[derive(Clone, Debug)]
pub struct StopArea {
    pub poly: Vec<[f64; 2]>,
    pub range: f64,
    /// Seconds a train stands (4, 10, 60, 1 000 000).
    pub seconds: f64,
    pub name: String,
}

impl StopArea {
    pub fn holds(&self, x: f64, z: f64) -> bool {
        if self.range > 0.0 && self.poly.iter().any(|p| (p[0] - x).hypot(p[1] - z) <= self.range) {
            return true;
        }
        let n = self.poly.len();
        if n < 3 {
            return false;
        }
        let mut inside = false;
        let mut j = n - 1;
        for i in 0..n {
            let (a, b) = (self.poly[i], self.poly[j]);
            if (a[1] > z) != (b[1] > z) && x < (b[0] - a[0]) * (z - a[1]) / (b[1] - a[1]) + a[0] {
                inside = !inside;
            }
            j = i;
        }
        inside
    }
}

/// One gate or bell model of a crossing: standing at the prefab.
#[derive(Clone, Debug)]
pub struct Gate {
    pub model: String,
    /// `state_anim[1]` (red) and `state_anim[2]` (orange to green) of the model unit.
    pub down: String,
    pub up: String,
    pub position: [f64; 3],
    /// Orientation (x, y, z, w).
    pub rotation: [f32; 4],
}

/// A level crossing: a prefab whose semaphore profile has a `barrier_distance` signal.
#[derive(Clone, Debug)]
pub struct Crossing {
    pub item: u64,
    /// The controlling signal (type `barrier_distance`).
    pub position: [f64; 3],
    pub gates: Vec<Gate>,
    /// The prefab's curves (a train only runs on its rail ones) and the distance along each at the point nearest the
    /// controlling signal. The signal's own lanes (`cross_line` rule, semaphore id) are the road's; the rail curves carry none.
    pub edges: Vec<(u32, f64)>,
    pub intervals: Intervals,
}

/// The profile's four distances and the minimum delay (`interval[]`, `cycle[]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Intervals {
    /// Rear of the train this far past the crossing: green again (fully raised) [inferred reading].
    pub green_clear: f64,
    /// Front of the train this far before the crossing: orange (lights, no animation).
    pub orange_to_red: f64,
    /// Front this far before the crossing: red (gates come down).
    pub red: f64,
    /// Rear this far past the crossing: orange to green (gates go up once `hold_s` has passed).
    pub orange_to_green: f64,
    /// Minimum delay after the orange-to-green distance before the barriers go up, seconds.
    pub hold_s: f64,
}

impl Default for Intervals {
    /// The stock `crossing` profile: `interval[] = (50, 550, 350, 20)`, `cycle[] = 4`.
    fn default() -> Self {
        Intervals { green_clear: 50.0, orange_to_red: 550.0, red: 350.0, orange_to_green: 20.0, hold_s: 4.0 }
    }
}

/// The state of a crossing's barriers (the order of the model's `state_anim[]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateState {
    /// A train is within `orange_to_red` meters: lights on, barriers still up (`state_anim[0]` is empty).
    OrangeToRed,
    /// Within `red`: barriers come down (`state_anim[1]`, `rr_l1_l_dwn.pma`).
    Red,
    /// The train has cleared: barriers go up (`state_anim[2]`, `rr_l1_l_up.pma`).
    OrangeToGreen,
    /// Up, no train near (`state_anim[3]` is empty).
    Green,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrossState {
    pub gate: GateState,
    /// Sim time the state began.
    pub since: f64,
    /// Sim time the train last cleared the orange-to-green distance while the state was red.
    pub clear_since: Option<f64>,
}

impl CrossState {
    pub fn green() -> Self {
        CrossState { gate: GateState::Green, since: f64::NEG_INFINITY, clear_since: None }
    }

    /// Whether the warning lights flash.
    pub fn lights(&self) -> bool {
        self.gate != GateState::Green
    }
}

/// One train as a crossing sees it: front and rear distances to the crossing along the train's way, positive
/// before the crossing and negative past it.
#[derive(Clone, Copy, Debug)]
pub struct Approach {
    pub front: f64,
    pub rear: f64,
}

/// 27.91 item 7 (TF11, open RT-CROSSING-LAMP): what each profile interval means is inferred, so none is acted on: the crossing's lamps and gates act
/// only while a train is inside the crossing item (the approach distances are 0), with no hold delay.
const INTERVAL_MEANING_READ: bool = false;

/// The intervals the crossing state machine runs on.
pub fn acting_intervals(read: &Intervals) -> Intervals {
    if INTERVAL_MEANING_READ { *read } else { Intervals { green_clear: 0.0, orange_to_red: 0.0, red: 0.0, orange_to_green: 0.0, hold_s: 0.0 } }
}

/// The next state of a crossing at time `now` for the trains near it. The reading of the four distances
/// (`world-content-2.md` 20.4, inferred): the lights come on and the state is orange when a front is within
/// `orange_to_red`, the barriers go down when a front is within `red`, they stay down until the rear is
/// `orange_to_green` past the crossing and `hold_s` seconds have gone by, then go up (the up animation), and
/// the crossing is green once the rear is `green_clear` past and the animation is done.
pub fn next_gate(cur: CrossState, now: f64, trains: &[Approach], iv: &Intervals) -> CrossState {
    // A train counts while its rear has not cleared the orange-to-green distance.
    let live = |a: &&Approach| a.rear > -iv.orange_to_green;
    let near_red = trains.iter().filter(live).any(|a| a.front <= iv.red);
    let near_orange = trains.iter().filter(live).any(|a| a.front <= iv.orange_to_red);
    let go = |gate| CrossState { gate, since: now, clear_since: None };
    match cur.gate {
        GateState::Green => {
            if near_red {
                go(GateState::Red)
            } else if near_orange {
                go(GateState::OrangeToRed)
            } else {
                cur
            }
        }
        GateState::OrangeToRed => {
            if near_red {
                go(GateState::Red)
            } else if !near_orange {
                go(GateState::Green)
            } else {
                cur
            }
        }
        GateState::Red => {
            if near_red || near_orange {
                return CrossState { clear_since: None, ..cur };
            }
            let clear = cur.clear_since.unwrap_or(now);
            if now - clear >= iv.hold_s && now - cur.since >= GATE_ANIM_S {
                go(GateState::OrangeToGreen)
            } else {
                CrossState { clear_since: Some(clear), ..cur }
            }
        }
        GateState::OrangeToGreen => {
            if near_red {
                go(GateState::Red)
            } else if near_orange {
                go(GateState::OrangeToRed)
            } else if now - cur.since >= GATE_ANIM_S && trains.iter().all(|a| a.rear <= -iv.green_clear) {
                go(GateState::Green)
            } else {
                cur
            }
        }
    }
}

/// Seconds into the animation that is playing, for a state: the down animation in `Red`, the up animation in
/// `OrangeToGreen`; the end pose for the others. Returns (is the down clip, seconds).
pub fn gate_clip(s: &CrossState, now: f64) -> (bool, f64) {
    match s.gate {
        GateState::Red => (true, (now - s.since).clamp(0.0, GATE_ANIM_S)),
        GateState::OrangeToGreen => (false, (now - s.since).clamp(0.0, GATE_ANIM_S)),
        // Before the first red the barriers stand up: the end of the up clip.
        GateState::OrangeToRed | GateState::Green => (false, GATE_ANIM_S),
    }
}

/// What the map holds for trains, read around a spot.
#[derive(Default)]
pub struct TrainMap {
    pub stops: Vec<StopArea>,
    pub crossings: Vec<Crossing>,
    /// Polylines of `Trajectory` items with access rule `train_only`.
    pub trajectories: Vec<Vec<DVec3>>,
    /// Counts for the report: stop spots by rule token.
    pub stop_rules: HashMap<String, usize>,
}

fn dquat(q: [f32; 4]) -> glam::DQuat {
    glam::DQuat::from_xyzw(f64::from(q[1]), f64::from(q[2]), f64::from(q[3]), f64::from(q[0])).normalize()
}

fn stop_seconds(rule: &str) -> Option<f64> {
    Some(match rule.strip_prefix("train_stop_")? {
        "v" => 4.0,
        "s" => 10.0,
        "l" => 60.0,
        "f" => 1_000_000.0,
        _ => return None,
    })
}

impl TrainMap {
    /// Reads the map within `radius` of `center`: stop spots, crossings (with the rail curves of `graph`
    /// that run through them) and `train_only` trajectories. Allocates and reads files: start-up or a job.
    pub fn build(vfs: &Vfs, defs: &WorldDefs, jobs: &Jobs, graph: &Graph, map_name: &str, center: [f64; 2], radius: f64) -> Result<TrainMap> {
        wts_trace::zone!("train map build");
        let index = MapIndex::open(vfs, map_name);
        let sectors = index.sectors_in([center[0] - radius, center[1] - radius, center[0] + radius, center[1] + radius]);
        let loaded = map::load(vfs, jobs, map_name, &sectors)?;
        let cities = map::city_states(vfs, &loaded);
        let mut out = TrainMap::default();
        let in_range = |p: [f64; 3]| (p[0] - center[0]).hypot(p[2] - center[1]) <= radius;
        // Prefab edges by item uid, for the crossings.
        let uid_index: HashMap<u64, u32> = graph.items.iter().enumerate().map(|(i, it)| (it.uid, i as u32)).collect();
        let mut prefab_edges: HashMap<u32, Vec<u32>> = HashMap::new();
        for (i, e) in graph.edges.iter().enumerate() {
            if e.kind == kind::PREFAB {
                prefab_edges.entry(e.item).or_default().push(i as u32);
            }
        }
        let mut descs: HashMap<String, Option<wts_formats::ppd::Descriptor>> = HashMap::new();
        for item in &loaded.items {
            match &item.data {
                ItemData::TrafficArea(t) => {
                    let rule = t.rule.to_string();
                    let Some(seconds) = stop_seconds(&rule) else { continue };
                    let poly: Vec<[f64; 2]> = t.node_uids.iter().filter_map(|u| loaded.node(*u)).map(|n| {
                        let p = node_position(n);
                        [p[0], p[2]]
                    }).collect();
                    if poly.is_empty() || !poly.iter().any(|p| in_range([p[0], 0.0, p[1]])) {
                        continue;
                    }
                    *out.stop_rules.entry(rule.clone()).or_default() += 1;
                    out.stops.push(StopArea { poly, range: f64::from(t.range), seconds, name: rule });
                }
                ItemData::Trajectory(t) => {
                    if t.access_rule.to_string() != "train_only" {
                        continue;
                    }
                    let nodes: Vec<_> = t.node_uids.iter().filter_map(|u| loaded.node(*u)).collect();
                    if nodes.len() < 2 || !in_range(node_position(nodes[0])) {
                        continue;
                    }
                    let mut pts: Vec<DVec3> = Vec::new();
                    for w in nodes.windows(2) {
                        let (p0, p1) = (DVec3::from(node_position(w[0])), DVec3::from(node_position(w[1])));
                        let chord = p1 - p0;
                        let len = chord.length();
                        let tangent = |n: &wts_formats::map::Node| {
                            let t = dquat(n.rotation) * DVec3::NEG_Z;
                            if t.dot(chord) < 0.0 { -t } else { t }
                        };
                        let (m0, m1) = (tangent(w[0]) * len, tangent(w[1]) * len);
                        let k = ((len / 5.0).ceil() as usize).clamp(2, 200);
                        for s in 0..=k {
                            let t = s as f64 / k as f64;
                            let (t2, t3) = (t * t, t * t * t);
                            let p = p0 * (2.0 * t3 - 3.0 * t2 + 1.0) + m0 * (t3 - 2.0 * t2 + t) + p1 * (-2.0 * t3 + 3.0 * t2) + m1 * (t3 - t2);
                            if s > 0 || pts.is_empty() {
                                pts.push(p);
                            }
                        }
                    }
                    out.trajectories.push(pts);
                }
                ItemData::Prefab(p) => {
                    let Some(node) = p.head.node_uids.first().and_then(|u| loaded.node(*u)) else { continue };
                    let np = node_position(node);
                    if !in_range(np) {
                        continue;
                    }
                    let Some(ppd) = defs.prefabs.get(&p.head.model.to_string()).and_then(|u| u.get("prefab_desc")) else { continue };
                    let desc = descs.entry(ppd.to_string()).or_insert_with(|| wts_formats::ppd::parse(&vfs.read(ppd).ok()?).ok());
                    let Some(desc) = desc else { continue };
                    if !desc.semaphores.iter().any(|s| s.profile.contains("crossing")) && !p.semaphore_profile.to_string().contains("crossing") {
                        continue;
                    }
                    let Some(origin) = desc.nodes.get(usize::from(p.head.origin_index)) else { continue };
                    let dir = Vec3::from(origin.direction);
                    let ppd_yaw = f64::from((-dir.x).atan2(-dir.z));
                    let rot = dquat(node.rotation) * glam::DQuat::from_rotation_y(-ppd_yaw);
                    let at = DVec3::from(np) - rot * Vec3::from(origin.position).as_dvec3();
                    let own = p.semaphore_profile.to_string();
                    let state_here = map::nearest_state(&cities, np[0], np[2]).to_string();
                    let mut controller: Option<(u32, [f64; 3], Intervals)> = None;
                    let mut gates = Vec::new();
                    for s in &desc.semaphores {
                        let base = if own.is_empty() { s.profile.as_str() } else { own.as_str() };
                        let resolved = defs.semaphore_variant(base, &state_here);
                        let position = at + rot * Vec3::from(s.position).as_dvec3();
                        if std::env::var_os("WTS_TRAIN_DEBUG").is_some() {
                            eprintln!("crossing signal id {} profile '{resolved}' state '{state_here}' unit {:?}", s.id, defs.semaphore_unit_exact(&resolved, s.id, &state_here).map(|u| u.name.clone()));
                        }
                        let types = crate::signals::inherited_list(defs, &resolved, "type");
                        let ty = types.get(s.id as usize).or(types.last()).map_or("", |t| t.trim());
                        if ty == "barrier_distance" && controller.is_none() {
                            let iv = crate::signals::inherited_list(defs, &resolved, "interval").first().map(|l| crate::signals::floats(l)).filter(|v| v.len() == 4);
                            let hold = crate::signals::inherited_list(defs, &resolved, "cycle").first().and_then(|c| c.trim().parse::<f64>().ok());
                            let def = Intervals::default();
                            let intervals = match iv {
                                Some(v) => Intervals { green_clear: f64::from(v[0]), orange_to_red: f64::from(v[1]), red: f64::from(v[2]), orange_to_green: f64::from(v[3]), hold_s: hold.unwrap_or(def.hold_s) },
                                None => def,
                            };
                            controller = Some((s.id, position.to_array(), intervals));
                        }
                        if let Some(unit) = defs.semaphore_unit_exact(&resolved, s.id, &state_here)
                            && let Some(model) = unit.get("model_desc")
                        {
                            // The clips in state order: red (the barriers come down), then orange to green (they go up). The
                            // sii reader drops array indices and may drop empty entries, so they are taken by file name.
                            let clips: Vec<String> = unit.all("state_anim").map(|a| a.trim().trim_matches('"').trim_start_matches('/').to_string()).filter(|a| a.ends_with(".pma")).collect();
                            let clean = |a: Option<&String>| a.cloned().unwrap_or_default();
                            gates.push(Gate { model: model.trim_start_matches('/').to_string(), down: clean(clips.first()), up: clean(clips.get(1)), position: position.to_array(), rotation: (rot * dquat(s.rotation)).as_quat().to_array() });
                        }
                    }
                    let Some((_, position, intervals)) = controller else { continue };
                    let mut edges = Vec::new();
                    if let Some(list) = uid_index.get(&item.header.uid).and_then(|i| prefab_edges.get(i)) {
                        for &e in list {
                            // Distance along the curve at its point nearest the controlling signal.
                            let n = usize::from(graph.edges[e as usize].point_count);
                            let (mut best, mut run, mut at_s) = (f64::MAX, 0.0, 0.0);
                            for i in 0..n.saturating_sub(1) {
                                let (a, b) = (DVec3::from(graph.point(e, i)), DVec3::from(graph.point(e, i + 1)));
                                let ab = b - a;
                                let l2 = ab.x * ab.x + ab.z * ab.z;
                                let t = if l2 > 1e-9 { (((position[0] - a.x) * ab.x + (position[2] - a.z) * ab.z) / l2).clamp(0.0, 1.0) } else { 0.0 };
                                let d = (a + ab * t - DVec3::from(position)).truncate_y().length();
                                if d < best {
                                    best = d;
                                    at_s = run + ab.length() * t;
                                }
                                run += ab.length();
                            }
                            edges.push((e, at_s));
                        }
                    }
                    out.crossings.push(Crossing { item: item.header.uid, position, gates, edges, intervals });
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

trait TruncateY {
    fn truncate_y(self) -> DVec3;
}
impl TruncateY for DVec3 {
    fn truncate_y(self) -> DVec3 {
        DVec3::new(self.x, 0.0, self.z)
    }
}

/// Whether a stop is being served.
#[derive(Clone, Copy, Debug)]
enum Stopping {
    /// Driving; `released` is the stop area it left or is leaving (it does not stop for it again).
    No { released: Option<u32> },
    /// Slowing for area `area`, its entry at path distance `entry`.
    Braking { area: u32, entry: f64 },
    /// Standing in area `area` until sim time `until`.
    Standing { area: u32, until: f64 },
}

/// One live train.
#[derive(Clone, Debug)]
pub struct Train {
    pub id: u32,
    pub alive: bool,
    /// Library entry the caller put on it (which consist is drawn).
    pub consist: u32,
    pub passenger: bool,
    pub wire: bool,
    path: Vec<PathEdge>,
    /// Distance of the locomotive's front from the path's origin, meters.
    pub head: f64,
    pub speed: f64,
    /// Total length of the consist, meters.
    pub len: f64,
    max_speed: f64,
    stopping: Stopping,
    standing_for: f64,
    /// Whether the horn would be sounding (a crossing within [`HORN_START_M`] ahead).
    pub horn: bool,
    pub age: f64,
}

/// Counts for the report.
#[derive(Clone, Copy, Debug, Default)]
pub struct TrainStats {
    pub spawned: u32,
    pub despawned_far: u32,
    pub despawned_end: u32,
    pub despawned_stuck: u32,
    pub stops_served: u32,
    pub crossings_closed: u32,
    pub max_alive: u32,
    /// Spawn attempts that found no point or whose consist could not be built.
    pub attempts_failed: u32,
    pub attempts: u32,
}

/// The train simulation.
pub struct TrainSim {
    graph: std::sync::Arc<Graph>,
    rails: Vec<RailEdge>,
    map: TrainMap,
    /// Extra edges: trajectories, with the first and last point.
    extra: Vec<Vec<DVec3>>,
    /// Edges that continue an extra edge or are reached from it: (extra id, successor ids).
    extra_next: Vec<Vec<EdgeId>>,
    /// Graph edge id to the extra edges that start where it ends.
    to_extra: HashMap<u32, Vec<EdgeId>>,
    pub trains: Vec<Train>,
    pub states: Vec<CrossState>,
    /// Edges of crossings by edge id: (crossing index, distance at the crossing along the edge).
    cross_edge: HashMap<u32, (usize, f64)>,
    time: f64,
    timer: f64,
    rng: u64,
    next_id: u32,
    pub stats: TrainStats,
    scratch: Vec<Approach>,
    /// For tests with a fixed camera: a train stays while any part of it is within this far of the player.
    pub keep_within: Option<f64>,
    /// Previous rail edges of each edge a train can reach, in discovery order (the backward shift of traffic-complete 3.7).
    prev: HashMap<EdgeId, Vec<EdgeId>>,
    /// The shifted front of the last picked spawn point: (edge, position), taken by [`TrainSim::spawn`].
    spawn_at: Option<(EdgeId, f64)>,
}

/// Crossing look-ahead and point shift of one train spawn point (traffic-complete 3.7 [code]+[data]). Walk forward from
/// `pos` on `edge` through the last successor of each lane; a crossing within `c` (the start lane's own item never checked)
/// gives the shortfall, and the point moves back by it across the last predecessor of each lane, clamped to 0 at a lane with
/// none. No crossing, a dead end, or `c` = 0: the point stays. The point is never dropped (C-P1-20).
pub fn shifted_point(edge: u32, pos: f64, c: f64, len: impl Fn(u32) -> f64, next_last: impl Fn(u32) -> Option<u32>, crossing: impl Fn(u32) -> bool, prev_last: impl Fn(u32) -> Option<u32>) -> (u32, f64) {
    if c <= 0.0 {
        return (edge, pos);
    }
    let (mut cur, mut steps) = (edge, 0);
    let walk = crate::attempt::crossing_walk(c as f32, (len(edge) - pos) as f32, || {
        steps += 1;
        let n = if steps > 256 { None } else { next_last(cur) }?;
        cur = n;
        Some(crate::attempt::WalkLane { length: len(n) as f32, crossing: crossing(n) })
    });
    let crate::attempt::Walk::Crossing(short) = walk else { return (edge, pos) };
    if short <= 0.0 {
        return (edge, pos);
    }
    let mut at = edge;
    let (_, p) = crate::attempt::shift_back(pos as f32, short, || {
        let pv = prev_last(at)?;
        at = pv;
        Some(len(pv) as f32)
    });
    (at, f64::from(p))
}

fn rail_spawns(lane_type: &str) -> Option<Spawns> {
    let rest = lane_type.strip_prefix("traffic_lane.rail")?;
    if RailKind::of(lane_type) == Some(RailKind::Other) || RailKind::of(lane_type).is_none() {
        return None;
    }
    Some(if rest.starts_with(".train_wire") {
        Spawns::Wire
    } else if rest.starts_with(".train.passenger") {
        Spawns::Passenger
    } else if rest.starts_with(".train.cargo") {
        Spawns::Cargo
    } else {
        Spawns::Both
    })
}

impl TrainSim {
    pub fn new(graph: std::sync::Arc<Graph>, map: TrainMap, seed: u64) -> TrainSim {
        let mut rails = Vec::new();
        for (i, e) in graph.edges.iter().enumerate() {
            if e.kind != kind::ROAD || e.lane_type == u16::MAX || e.point_count < 2 {
                continue;
            }
            if let Some(spawns) = rail_spawns(graph.name(u32::from(e.lane_type))) {
                rails.push(RailEdge { id: i as u32, spawns });
            }
        }
        // Trajectories join the rails whose end lies at their start.
        let extra = map.trajectories.clone();
        let base = graph.edges.len() as u32;
        let mut to_extra: HashMap<u32, Vec<EdgeId>> = HashMap::new();
        let mut extra_next: Vec<Vec<EdgeId>> = vec![Vec::new(); extra.len()];
        for (k, pts) in extra.iter().enumerate() {
            let (first, last) = (pts[0], *pts.last().unwrap());
            for r in &rails {
                let n = usize::from(graph.edges[r.id as usize].point_count);
                let (rs, re) = (DVec3::from(graph.point(r.id, 0)), DVec3::from(graph.point(r.id, n - 1)));
                if (re - first).length() < 6.0 {
                    to_extra.entry(r.id).or_default().push(base + k as u32);
                }
                if (rs - last).length() < 6.0 {
                    extra_next[k].push(r.id);
                }
            }
        }
        let mut cross_edge = HashMap::new();
        for (ci, c) in map.crossings.iter().enumerate() {
            for &(e, s) in &c.edges {
                cross_edge.insert(e, (ci, s));
            }
        }
        let states = vec![CrossState::green(); map.crossings.len()];
        let mut sim = TrainSim { graph, rails, map, extra, extra_next, to_extra, trains: Vec::with_capacity(MAX_TRAINS), states, cross_edge, time: 0.0, timer: 0.0, rng: seed | 1, next_id: 0, stats: TrainStats::default(), scratch: Vec::with_capacity(MAX_TRAINS), keep_within: None, prev: HashMap::new(), spawn_at: None };
        // Predecessor lists for the 3.7 shift: every edge reachable from a rail lane, built once here (outside the frame).
        let mut seen: std::collections::HashSet<EdgeId> = sim.rails.iter().map(|r| r.id).collect();
        let mut todo: Vec<EdgeId> = sim.rails.iter().map(|r| r.id).collect();
        let mut tmp = Vec::new();
        while let Some(e) = todo.pop() {
            sim.next_edges(e, &mut tmp);
            for &n in &tmp {
                let l = sim.prev.entry(n).or_default();
                if !l.contains(&e) {
                    l.push(e);
                }
                if seen.insert(n) {
                    todo.push(n);
                }
            }
        }
        sim.timer = sim.draw_timer();
        sim
    }

    pub fn map(&self) -> &TrainMap {
        &self.map
    }

    pub fn rail_edge_count(&self) -> usize {
        self.rails.len()
    }

    pub fn time(&self) -> f64 {
        self.time
    }

    fn rand(&mut self) -> f64 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        (self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn draw_timer(&mut self) -> f64 {
        let u = self.rand();
        (TIMER_P_LO + (TIMER_P_HI - TIMER_P_LO) * u) / (FREQUENCY * TIMER_SCALE)
    }

    // ---- geometry of an edge id

    fn n_points(&self, id: EdgeId) -> usize {
        if (id as usize) < self.graph.edges.len() { usize::from(self.graph.edges[id as usize].point_count) } else { self.extra[id as usize - self.graph.edges.len()].len() }
    }

    fn point(&self, id: EdgeId, i: usize) -> DVec3 {
        if (id as usize) < self.graph.edges.len() { DVec3::from(self.graph.point(id, i)) } else { self.extra[id as usize - self.graph.edges.len()][i] }
    }

    fn edge_len(&self, id: EdgeId) -> f64 {
        (0..self.n_points(id).saturating_sub(1)).map(|i| (self.point(id, i + 1) - self.point(id, i)).length()).sum()
    }

    /// Point and unit direction at path distance `d`. `None` before the path's first point.
    pub fn point_at(&self, t: &Train, d: f64) -> Option<(DVec3, DVec3)> {
        let first = t.path.first()?;
        if d < first.start - 1e-6 {
            return None;
        }
        let pe = t.path.iter().rev().find(|p| p.start <= d).unwrap_or(first);
        let mut left = (d - pe.start).max(0.0);
        let n = self.n_points(pe.id);
        for i in 0..n.saturating_sub(1) {
            let (a, b) = (self.point(pe.id, i), self.point(pe.id, i + 1));
            let l = (b - a).length();
            if left <= l || i + 2 == n {
                let dir = if l > 1e-9 { (b - a) / l } else { DVec3::NEG_Z };
                return Some((a + dir * left.min(l.max(left)), dir));
            }
            left -= l;
        }
        None
    }

    fn end_of(&self, t: &Train) -> f64 {
        t.path.last().map_or(0.0, |p| p.start + p.len)
    }

    /// Successors that are rail: graph rail lanes, prefab curves, trajectories.
    fn next_edges(&self, id: EdgeId, out: &mut Vec<EdgeId>) {
        out.clear();
        let base = self.graph.edges.len();
        if (id as usize) >= base {
            out.extend(self.extra_next[id as usize - base].iter().copied());
            return;
        }
        for &s in self.graph.successors(id) {
            if link::kind(s) != link::CONTINUE {
                continue;
            }
            let t = link::edge(s);
            let e = &self.graph.edges[t as usize];
            let ok = match e.kind {
                kind::PREFAB => true,
                kind::ROAD => e.lane_type != u16::MAX && rail_spawns(self.graph.name(u32::from(e.lane_type))).is_some(),
                _ => false,
            };
            if ok {
                out.push(t);
            }
        }
        if let Some(x) = self.to_extra.get(&id) {
            out.extend(x.iter().copied());
        }
    }

    fn push_edge(&self, t: &mut Train, id: EdgeId) {
        let start = self.end_of(t);
        let len = self.edge_len(id);
        t.path.push(PathEdge { id, start, len });
    }

    /// Extends the path to `LOOKAHEAD` past the front. Returns false at a dead end with less than that.
    fn extend(&mut self, ti: usize) {
        let mut tmp: Vec<EdgeId> = Vec::new();
        for _ in 0..64 {
            let (head, end, last) = {
                let t = &self.trains[ti];
                (t.head, self.end_of(t), t.path.last().map(|p| p.id))
            };
            if end >= head + LOOKAHEAD {
                return;
            }
            let Some(last) = last else { return };
            self.next_edges(last, &mut tmp);
            if tmp.is_empty() {
                return;
            }
            // At a split: one at random (rail switches carry no priority we read).
            let pick = tmp[(self.rand() * tmp.len() as f64) as usize % tmp.len()];
            let mut t = std::mem::replace(&mut self.trains[ti], Train::empty());
            self.push_edge(&mut t, pick);
            self.trains[ti] = t;
        }
    }

    /// The first rail lane edge nearest to (x, z) within `within` meters, with the distance along it.
    pub fn nearest_rail(&self, x: f64, z: f64, within: f64) -> Option<(u32, f64)> {
        let mut best: Option<(u32, f64, f64)> = None;
        for r in &self.rails {
            let n = usize::from(self.graph.edges[r.id as usize].point_count);
            let mut run = 0.0;
            for i in 0..n - 1 {
                let (a, b) = (DVec3::from(self.graph.point(r.id, i)), DVec3::from(self.graph.point(r.id, i + 1)));
                let ab = b - a;
                let l2 = ab.x * ab.x + ab.z * ab.z;
                let t = if l2 > 1e-9 { (((x - a.x) * ab.x + (z - a.z) * ab.z) / l2).clamp(0.0, 1.0) } else { 0.0 };
                let d = (a.x + ab.x * t - x).hypot(a.z + ab.z * t - z);
                if d < within && best.is_none_or(|b| d < b.2) {
                    best = Some((r.id, run + ab.length() * t, d));
                }
                run += ab.length();
            }
        }
        best.map(|b| (b.0, b.1))
    }

    /// Whether a path from `id` meets a crossing within `limit` meters (`crossing_distance_min`).
    /// The spawn point at the start of `id` after the crossing look-ahead and shift (traffic-complete 3.7).
    fn spawn_point(&self, id: EdgeId, c: f64) -> (EdgeId, f64) {
        let next_last = |e: EdgeId| {
            let mut t = Vec::new();
            self.next_edges(e, &mut t);
            t.last().copied()
        };
        shifted_point(id, 0.0, c, |e| self.edge_len(e), next_last, |e| self.cross_edge.contains_key(&e), |e| self.prev.get(&e).and_then(|l| l.last().copied()))
    }

    /// Places a new train: its front at the start of `edge` (so the consist comes in from there), going full
    /// speed. The caller built a consist of `len` meters whose fastest speed is `max_speed_ms`.
    pub fn spawn(&mut self, edge: u32, s: f64, req: &SpawnRequest, consist: u32, len: f64, max_speed_ms: f64) -> bool {
        if self.trains.iter().filter(|t| t.alive).count() >= MAX_TRAINS {
            return false;
        }
        let mut t = Train::empty();
        t.id = self.next_id;
        self.next_id += 1;
        t.alive = true;
        t.consist = consist;
        t.passenger = req.passenger;
        t.wire = req.wire;
        t.len = len;
        t.max_speed = max_speed_ms;
        t.speed = max_speed_ms;
        // A picked point that the crossing look-ahead moved (traffic-complete 3.7) starts at its shifted position.
        let s = match self.spawn_at.take() {
            Some((e, p)) if e == edge => s + p,
            _ => s,
        };
        t.path.push(PathEdge { id: edge, start: -s, len: self.edge_len(edge) });
        t.head = 0.0;
        self.trains.push(t);
        let ti = self.trains.len() - 1;
        self.extend(ti);
        self.stats.spawned += 1;
        self.stats.max_alive = self.stats.max_alive.max(self.trains.iter().filter(|t| t.alive).count() as u32);
        true
    }

    /// Whether a type limit forbids a train of this type now (one live train per vehicle type).
    fn type_busy(&self, wire: bool) -> bool {
        self.trains.iter().any(|t| t.alive && t.wire == wire)
    }

    /// One step of `dt` seconds with the player at `player` looking along `forward` (unit, ground plane).
    /// Returns a spawn request when the timer fired and a point was found: the caller builds a consist and
    /// calls [`TrainSim::spawn`] (and may decline).
    pub fn step(&mut self, dt: f64, player: [f64; 3], forward: [f64; 2]) -> Option<SpawnRequest> {
        wts_trace::zone!("trains step");
        self.time += dt;
        for ti in 0..self.trains.len() {
            if self.trains[ti].alive {
                self.drive(ti, dt, player, forward);
            }
        }
        self.trains.retain(|t| t.alive);
        self.update_crossings();
        self.timer -= dt;
        if self.timer > 0.0 {
            return None;
        }
        self.timer += self.draw_timer();
        self.stats.attempts += 1;
        let req = self.pick_spawn(player, forward);
        if req.is_none() {
            self.stats.attempts_failed += 1;
        }
        req
    }

    /// A rail lane that starts 600 to 800 m ahead of the player or 200 to 250 m behind, no crossing within 450 m
    /// of it, and a train type that is not already alive.
    fn pick_spawn(&mut self, player: [f64; 3], forward: [f64; 2]) -> Option<SpawnRequest> {
        let mut cands: Vec<(u32, Spawns)> = Vec::new();
        for r in &self.rails {
            let p = self.graph.point(r.id, 0);
            let (dx, dz) = (p[0] - player[0], p[2] - player[2]);
            let d = dx.hypot(dz);
            let ahead = dx * forward[0] + dz * forward[1] > 0.0;
            let ok = if ahead { (SPAWN_AHEAD_NEAR..SPAWN_AHEAD_NEAR + SPAWN_RING_WIDTH).contains(&d) } else { (SPAWN_BEHIND_NEAR..SPAWN_BEHIND_NEAR + 50.0).contains(&d) };
            if ok {
                cands.push((r.id, r.spawns));
            }
        }
        while !cands.is_empty() {
            let k = (self.rand() * cands.len() as f64) as usize % cands.len();
            let (edge, spawns) = cands.swap_remove(k);
            let (passenger, wire) = match spawns {
                Spawns::Cargo => (false, false),
                Spawns::Passenger => (true, false),
                Spawns::Wire => (true, true),
                Spawns::Both => (self.rand() < 0.5, false),
            };
            if self.type_busy(wire) {
                continue;
            }
            // traffic-complete 3.7: a point within 450 m of a crossing moves back along the track; it is never dropped.
            let (at, pos) = self.spawn_point(edge, CROSSING_DISTANCE_MIN);
            self.spawn_at = Some((at, pos));
            return Some(SpawnRequest { edge: at, passenger, wire, seed: (self.rng >> 8) ^ u64::from(edge) });
        }
        None
    }

    fn drive(&mut self, ti: usize, dt: f64, player: [f64; 3], forward: [f64; 2]) {
        self.extend(ti);
        let time = self.time;
        // ---- what limits the speed
        let (target, horn) = {
            let t = &self.trains[ti];
            let mut target = t.max_speed;
            let end = self.end_of(t);
            // The way ends: stop before the last point.
            if end < t.head + LOOKAHEAD {
                let room = (end - t.head - STOP_FRONT_MARGIN).max(0.0);
                target = target.min((2.0 * BRAKE * room).sqrt());
            }
            if let Stopping::Braking { entry, .. } = t.stopping {
                let room = (entry - t.head - STOP_FRONT_MARGIN).max(0.0);
                target = target.min((2.0 * BRAKE * room).sqrt());
            }
            if matches!(t.stopping, Stopping::Standing { .. }) {
                target = 0.0;
            }
            (target, self.horn_ahead(t))
        };
        // ---- stop spots
        self.update_stopping(ti);
        let t = &mut self.trains[ti];
        t.horn = horn;
        t.age += dt;
        let dv = (target - t.speed).clamp(-BRAKE * dt, ACCEL * dt);
        t.speed = (t.speed + dv).max(0.0);
        if let Stopping::Braking { area, entry } = t.stopping
            && t.speed < 0.05
            && entry - t.head < STOP_FRONT_MARGIN + 3.0
        {
            let secs = self.map.stops[area as usize].seconds;
            t.stopping = Stopping::Standing { area, until: time + secs };
            self.stats.stops_served += 1;
        }
        let t = &mut self.trains[ti];
        if let Stopping::Standing { area, until } = t.stopping
            && time >= until
        {
            t.stopping = Stopping::No { released: Some(area) };
        }
        t.head += t.speed * dt;
        if t.speed < 0.05 && !matches!(t.stopping, Stopping::Standing { .. }) {
            t.standing_for += dt;
        } else {
            t.standing_for = 0.0;
        }
        // ---- trim the path behind the rear
        let keep = t.head - t.len - KEEP_BEHIND;
        while t.path.len() > 1 && t.path[0].start + t.path[0].len < keep {
            t.path.remove(0);
        }
        // ---- taken out
        let t = &self.trains[ti];
        let stuck = t.standing_for > STUCK_S;
        let end_reached = t.head - t.len > self.end_of(t) + 1.0;
        let near = self.near_player(t, player, forward);
        let mut out = None;
        if end_reached {
            out = Some(0);
        } else if stuck && !near {
            out = Some(1);
        } else if !near && t.age > 5.0 {
            out = Some(2);
        }
        if let Some(why) = out {
            self.trains[ti].alive = false;
            match why {
                0 => self.stats.despawned_end += 1,
                1 => self.stats.despawned_stuck += 1,
                _ => self.stats.despawned_far += 1,
            }
        }
    }

    /// Whether any part of the train is inside the keep region around the player.
    fn near_player(&self, t: &Train, player: [f64; 3], forward: [f64; 2]) -> bool {
        let n = 12;
        for k in 0..=n {
            let d = t.head - t.len * k as f64 / n as f64;
            let Some((p, _)) = self.point_at(t, d) else { continue };
            let (dx, dz) = (p.x - player[0], p.z - player[2]);
            let ahead = dx * forward[0] + dz * forward[1] > 0.0;
            if dx.hypot(dz) <= self.keep_within.unwrap_or(if ahead { DESPAWN_AHEAD } else { DESPAWN_BEHIND }) {
                return true;
            }
        }
        false
    }

    fn horn_ahead(&self, t: &Train) -> bool {
        for pe in &t.path {
            if let Some(&(ci, s)) = self.cross_edge.get(&pe.id) {
                let _ = ci;
                let at = pe.start + s;
                let d = at - t.head;
                if d > 0.0 && d < HORN_START_M {
                    return true;
                }
            }
        }
        false
    }

    /// Finds the next stop spot on the way (scanning 2 m steps up to the braking distance plus margin) and
    /// moves between the stopping states.
    fn update_stopping(&mut self, ti: usize) {
        let (head, speed, st) = {
            let t = &self.trains[ti];
            (t.head, t.speed, t.stopping)
        };
        match st {
            Stopping::No { released } => {
                // The front's point and the areas.
                let brake_d = speed * speed / (2.0 * BRAKE) + 30.0;
                let scan = brake_d.min(400.0);
                let t = &self.trains[ti];
                let mut found: Option<(u32, f64)> = None;
                let mut d = head;
                let inside_released = released.is_some_and(|a| self.point_at(t, head).is_some_and(|(p, _)| self.map.stops[a as usize].holds(p.x, p.z)));
                while d <= head + scan {
                    if let Some((p, _)) = self.point_at(t, d) {
                        for (i, a) in self.map.stops.iter().enumerate() {
                            if a.holds(p.x, p.z) && released != Some(i as u32) {
                                found = Some((i as u32, d));
                                break;
                            }
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                    d += 2.0;
                }
                let t = &mut self.trains[ti];
                if let Some((area, entry)) = found {
                    t.stopping = Stopping::Braking { area, entry };
                } else if released.is_some() && !inside_released {
                    t.stopping = Stopping::No { released: None };
                }
            }
            Stopping::Braking { .. } | Stopping::Standing { .. } => {}
        }
    }

    /// Where the train's front and rear are against crossing `ci` along the train's way; `None` when the crossing's
    /// rail curve is not on the planned path (not reached yet, or already left behind).
    pub fn approach(&self, t: &Train, ci: usize) -> Option<Approach> {
        t.path.iter().find_map(|pe| {
            let &(c, s) = self.cross_edge.get(&pe.id)?;
            (c == ci).then(|| {
                let at = pe.start + s;
                Approach { front: at - t.head, rear: at - (t.head - t.len) }
            })
        })
    }

    /// One line per planned edge of a train, for reports: id, kind, start distance and length.
    pub fn describe_path(&self, t: &Train) -> String {
        let mut out = format!("head {:.0} m speed {:.1} m/s len {:.0} m path:", t.head, t.speed, t.len);
        for pe in &t.path {
            let k = if (pe.id as usize) < self.graph.edges.len() { self.graph.edges[pe.id as usize].kind } else { 9 };
            out.push_str(&format!(" [{} k{} @{:.0}+{:.0}{}]", pe.id, k, pe.start, pe.len, if self.cross_edge.contains_key(&pe.id) { " X" } else { "" }));
        }
        out
    }

    /// The first crossing on the train's planned way.
    pub fn crossing_ahead(&self, t: &Train) -> Option<usize> {
        t.path.iter().find_map(|pe| self.cross_edge.get(&pe.id).map(|c| c.0))
    }

    /// Position of crossing `ci` on its rail curve and the curve's unit direction there.
    pub fn crossing_axis(&self, ci: usize) -> Option<(DVec3, DVec3)> {
        let &(e, s) = self.map.crossings.get(ci)?.edges.first()?;
        let t = Train { path: vec![PathEdge { id: e, start: 0.0, len: self.edge_len(e) }], ..Train::empty() };
        self.point_at(&t, s)
    }

    fn update_crossings(&mut self) {
        let now = self.time;
        for ci in 0..self.map.crossings.len() {
            self.scratch.clear();
            for ti in 0..self.trains.len() {
                if let Some(a) = self.approach(&self.trains[ti], ci) {
                    self.scratch.push(a);
                }
            }
            let next = next_gate(self.states[ci], now, &self.scratch, &acting_intervals(&self.map.crossings[ci].intervals));
            if next.gate == GateState::Red && self.states[ci].gate != GateState::Red {
                self.stats.crossings_closed += 1;
            }
            self.states[ci] = next;
        }
    }

    /// Frees the sim's path memory of a train that the caller dropped (nothing to do: trains own their paths).
    pub fn alive(&self) -> usize {
        self.trains.iter().filter(|t| t.alive).count()
    }

    pub fn rotation_of(dir: DVec3) -> Quat {
        let f = dir.as_vec3();
        let x = Vec3::Y.cross(-f).normalize_or_zero();
        Quat::from_mat3(&glam::Mat3::from_cols(x, (-f).cross(x), -f))
    }
}

impl Train {
    fn empty() -> Train {
        Train { id: 0, alive: false, consist: 0, passenger: false, wire: false, path: Vec::new(), head: 0.0, speed: 0.0, len: 0.0, max_speed: 0.0, stopping: Stopping::No { released: None }, standing_for: 0.0, horn: false, age: 0.0 }
    }

    pub fn standing(&self) -> bool {
        matches!(self.stopping, Stopping::Standing { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(script: &[(f64, f64, f64)], iv: &Intervals) -> Vec<(f64, GateState)> {
        // (time, front, rear) per step of 0.5 s
        let mut s = CrossState::green();
        let mut out = Vec::new();
        for &(t, front, rear) in script {
            s = next_gate(s, t, &[Approach { front, rear }], iv);
            out.push((t, s.gate));
        }
        out
    }

    /// 27.91 item 7: with the interval meaning unread the crossing acts only while the train is inside it.
    #[test]
    fn unread_interval_meaning_acts_only_inside_the_crossing_27_91() {
        let iv = acting_intervals(&Intervals::default());
        let s0 = CrossState { gate: GateState::Green, since: 0.0, clear_since: None };
        assert_eq!(next_gate(s0, 1.0, &[Approach { front: 300.0, rear: 500.0 }], &iv).gate, GateState::Green, "a train 300 m out lights nothing");
        assert_eq!(next_gate(s0, 1.0, &[Approach { front: 0.0, rear: 100.0 }], &iv).gate, GateState::Red, "the front is at the crossing");
    }

    /// A 200 m train at 20 m/s: orange at 550 m before, red at 350, up after the rear is 20 m past and 4 s later,
    /// green once the up animation is done and the rear is 50 m past.
    #[test]
    fn gates_follow_the_distances() {
        let iv = Intervals::default();
        let mut script = Vec::new();
        let mut t = 0.0;
        while t < 90.0 {
            let front = 700.0 - 20.0 * t;
            script.push((t, front, front + 200.0));
            t += 0.25;
        }
        let r = run(&script, &iv);
        let first = |g: GateState| r.iter().find(|(_, s)| *s == g).map(|x| x.0).unwrap();
        assert!((first(GateState::OrangeToRed) - 7.5).abs() < 0.3, "orange at {}", first(GateState::OrangeToRed));
        assert!((first(GateState::Red) - 17.5).abs() < 0.3);
        // rear passes at front = -200 -> t = 45; 20 m past -> front -220 -> t = 46; plus the hold of 4 s -> 50 s, but the down
        // animation (7.5 s) is long done.
        assert!((first(GateState::OrangeToGreen) - 50.0).abs() < 0.5, "up at {}", first(GateState::OrangeToGreen));
        let up = first(GateState::OrangeToGreen);
        let green_after = r.iter().find(|(t, s)| *t > up && *s == GateState::Green).map(|x| x.0).unwrap();
        assert!(green_after >= up + GATE_ANIM_S - 0.3, "green at {green_after}");
        // Never raised while the train is on the crossing.
        for ((t, s), (_, front, rear)) in r.iter().zip(&script) {
            if *front < 0.0 && *rear > 0.0 {
                assert_eq!(*s, GateState::Red, "at {t}");
            }
        }
    }

    /// A second train within the hold restarts the red.
    #[test]
    fn a_second_train_closes_the_gates_again() {
        let iv = Intervals::default();
        let mut s = CrossState { gate: GateState::OrangeToGreen, since: 0.0, clear_since: None };
        s = next_gate(s, 1.0, &[Approach { front: 300.0, rear: 500.0 }], &iv);
        assert_eq!(s.gate, GateState::Red);
    }

    /// traffic-complete 3.7 on a toy track 0 -> 1 -> 2 -> 3 (each 300 m, edge 3 a crossing), predecessors 2 -> 1 -> 0.
    fn toy(start: u32, pos: f64, c: f64) -> (u32, f64) {
        let next = |e: u32| (e < 3).then_some(e + 1);
        let prev = |e: u32| e.checked_sub(1);
        shifted_point(start, pos, c, |_| 300.0, next, |e| e == 3, prev)
    }

    #[test]
    fn a_train_point_near_a_crossing_moves_back_by_the_shortfall() {
        // RQ-T2: d counts the rest of each lane walked, not the length of the lane that holds the crossing.
        // Edge 1 at 200: d = 100 on entering 2, 400 on entering 3 (the crossing): shortfall 50, back to 150 on edge 1.
        assert_eq!(toy(1, 200.0, 450.0), (1, 150.0));
        // Edge 2 at 250: d = 50 on entering 3: shortfall 400, back across edge 1 to 150 on it.
        assert_eq!(toy(2, 250.0, 450.0), (1, 150.0));
        // Edge 2 at 0: d = 300, shortfall 150: onto edge 1 at 150.
        assert_eq!(toy(2, 0.0, 450.0), (1, 150.0));
        // Past the start of an unconnected track: clamped to 0.
        assert_eq!(toy(2, 280.0, 1000.0), (0, 0.0));
    }

    #[test]
    fn a_crossing_beyond_c_or_a_dead_end_leaves_the_point() {
        // Edge 1 at 0: d = 300 on entering 2, 600 > 450 before reaching 3: clear.
        assert_eq!(toy(1, 0.0, 450.0), (1, 0.0));
        // c = 0 (every road rule): no look-ahead.
        assert_eq!(toy(2, 299.0, 0.0), (2, 299.0));
        // The start lane's own item is never checked; nothing after it: a dead end, the point stays.
        assert_eq!(toy(3, 100.0, 450.0), (3, 100.0));
    }

    #[test]
    fn stop_area_polygon_and_range() {
        let a = StopArea { poly: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]], range: 0.0, seconds: 4.0, name: "train_stop_v".into() };
        assert!(a.holds(5.0, 5.0));
        assert!(!a.holds(15.0, 5.0));
        let b = StopArea { range: 8.0, ..a };
        assert!(b.holds(15.0, 5.0));
    }

    #[test]
    fn stop_rule_seconds() {
        assert_eq!(stop_seconds("train_stop_v"), Some(4.0));
        assert_eq!(stop_seconds("train_stop_l"), Some(60.0));
        assert_eq!(stop_seconds("train_stop_f"), Some(1_000_000.0));
        assert_eq!(stop_seconds("stop"), None);
    }
}
