//! Headless check of the drivable truck. Prints one table.
//!
//! ```text
//! drive_test [--game DIR] [--cook DIR] [--cache DIR] [--route FILE] [--truck NAME]
//!            [--chassis NAME] [--engine NAME] [--transmission NAME] [--jobs N] [--start-point I]
//! ```
//!
//! Scenarios (each starts a fresh truck and records its input log):
//! 1. `rest`: on the road at a point of the bench route (Barstow area, real
//!    map collision), parking brake on, 30 s.
//! 2. `straight`: level strip. Full throttle from rest: 0 to 60 mph, then on
//!    until the speed stops rising (top speed).
//! 3. `brake`: level strip. Up to 60 mph, then full brake to a stop.
//! 4. `circle`: level strip. 20 mph, then steering held for a 30 m radius.
//! 5. `lane`: level strip. 45 mph, then 12 ft to the left in 3 s.
//!
//! Scenarios 1 and 3 to 5 run three times: truck alone, with the stock 53 ft
//! box trailer loaded to its weight limit, and with it empty. The trailer
//! runs also check the coupling (the two coupling points stay together, no
//! jackknife) and that the wheels of both carry the whole weight at rest.
//!
//! Every tick of every scenario is checked for a blow-up (a value that is not
//! finite, or the truck far above the ground), for falling through the ground,
//! and for heap allocations inside `Truck::tick` (a counting allocator).
//!
//! After recording, every log is replayed once with a one-worker job pool and
//! the replay hashes are compared.
//!
//! Exit code 0 when every check passes, 1 otherwise.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rapier3d::math::{Rotation as Quat, Vector as Vec3};
use wts_cook::Store;
use wts_drive::collision::{CollisionView, CollisionWorld, SectorCollision, sector_of};
use wts_drive::truck::SteeringMode;
use wts_drive::{SUBSTEPS, TICK_HZ, TrailerChoice, TrailerSpec, TrailerState, Truck, TruckChoice, TruckSpec, TruckState, Tuning};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_input::{Controls, InputLog, InputPlayer};
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::SectorBuilder;

const MPH: f32 = 0.44704;
const FT: f64 = 3.28084;
const HZ: u64 = TICK_HZ as u64;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

/// Counts this thread's heap allocations (and reallocations).
struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocations() -> u64 {
    ALLOCATIONS.with(Cell::get)
}

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

/// Something that hands out the ground for a tick.
trait Ground {
    fn view(&mut self, pos: [f64; 3], vel: [f32; 3]) -> CollisionView;
}

/// The real map: sector packages built or read on jobs, collision made from them.
struct Map {
    jobs: Jobs,
    builder: SectorBuilder,
    store: Arc<Store>,
    world: CollisionWorld,
    stalls: u32,
    stall_ms: f64,
    loads: Vec<(SectorId, u32, f32)>,
}

struct Shared {
    vfs: Arc<Vfs>,
    defs: Arc<WorldDefs>,
    cook: PathBuf,
    cache: PathBuf,
    map: String,
}

impl Map {
    fn open(shared: &Shared, workers: usize) -> Result<Map> {
        let jobs = Jobs::new(workers);
        let index = shared.cook.join("index.wtsi");
        let builder = SectorBuilder::new(shared.vfs.clone(), shared.defs.clone(), &index, &jobs, &shared.map, &shared.cache)?;
        let mut world = CollisionWorld::new();
        world.set_known(builder.sectors());
        Ok(Map { jobs, builder, store: Arc::new(wts_cook::open(&index)?), world, stalls: 0, stall_ms: 0.0, loads: Vec::new() })
    }

    fn request(&mut self, pos: [f64; 3]) {
        let missing: Vec<SectorId> = self.world.missing(pos).collect();
        for id in missing {
            let b = self.builder.clone();
            self.world.submit(&self.jobs, id, Some(self.store.clone()), move || b.build(id).map(Arc::new));
        }
    }

    fn poll(&mut self) {
        if self.world.poll() > 0 {
            for id in self.world.loaded().collect::<Vec<_>>() {
                if !self.loads.iter().any(|l| l.0 == id) {
                    let c = &self.world.get(id).expect("listed as loaded");
                    self.loads.push((id, c.triangles, c.build_ms));
                }
            }
        }
    }

    /// Lets the builds in flight finish before the pool goes away.
    fn finish(mut self) -> Self {
        while self.world.pending() > 0 {
            self.world.poll();
            std::thread::sleep(Duration::from_millis(2));
        }
        self
    }
}

impl Ground for Map {
    fn view(&mut self, pos: [f64; 3], vel: [f32; 3]) -> CollisionView {
        self.poll();
        // Ask early for what lies ahead, drop what is far behind.
        let speed = (vel[0] * vel[0] + vel[2] * vel[2]).sqrt();
        if speed > 1.0 {
            for ahead in [800.0, 1600.0, 2400.0] {
                let k = ahead / f64::from(speed);
                self.request([pos[0] + f64::from(vel[0]) * k, pos[1], pos[2] + f64::from(vel[2]) * k]);
            }
        }
        let here = sector_of(pos[0], pos[2]);
        for id in self.world.loaded().collect::<Vec<_>>() {
            if (id.x - here.x).abs() > 1 || (id.z - here.z).abs() > 1 {
                self.world.remove(id);
            }
        }
        self.request(pos);
        if let Some(v) = self.world.view(pos) {
            return v;
        }
        // A needed sector is not in yet: the simulation waits (no tick is run).
        let started = Instant::now();
        self.stalls += 1;
        loop {
            std::thread::sleep(Duration::from_millis(1));
            self.poll();
            if let Some(v) = self.world.view(pos) {
                self.stall_ms += started.elapsed().as_secs_f64() * 1000.0;
                return v;
            }
        }
    }
}


/// A level strip of ground, 4 km wide and 24 km long, in sectors far from the map.
struct Pad {
    world: CollisionWorld,
}

const PAD_X: i32 = 200;
const PAD_Z: std::ops::RangeInclusive<i32> = 195..=200;
/// Start of the strip runs: near the +Z end, looking along -Z.
const PAD_START: [f64; 3] = [802_000.0, 0.02, 803_500.0];

impl Pad {
    fn new() -> Pad {
        let v = [[0.0, 0.0, 0.0], [4000.0, 0.0, 0.0], [4000.0, 0.0, 4000.0], [0.0, 0.0, 4000.0]];
        let mut world = CollisionWorld::new();
        world.set_known(PAD_Z.map(|z| SectorId::new(PAD_X, z)));
        for z in PAD_Z {
            let origin = [f64::from(PAD_X) * 4000.0, 0.0, f64::from(z) * 4000.0];
            world.insert(SectorCollision::from_triangles(SectorId::new(PAD_X, z), origin, &v, &[[0, 2, 1], [0, 3, 2]]));
        }
        Pad { world }
    }
}

impl Ground for Pad {
    fn view(&mut self, pos: [f64; 3], _vel: [f32; 3]) -> CollisionView {
        self.world.view(pos).expect("the strip is always loaded")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Rest,
    Straight,
    Brake,
    Circle,
    Lane,
}

/// A truck, alone or with a trailer and its cargo.
#[derive(Clone, Copy)]
struct Rig<'a> {
    name: &'static str,
    spec: &'a TruckSpec,
    trailer: Option<(&'a TrailerSpec, f32)>,
    /// Everything on the road, kg.
    mass: f32,
}

struct Recorded {
    rig: usize,
    kind: Kind,
    on_map: bool,
    position: [f64; 3],
    heading: [f64; 2],
    log: InputLog,
    hash: u64,
}

/// What every tick is checked for.
#[derive(Default)]
struct Health {
    ticks: u64,
    allocations: u64,
    /// Height of the chassis origin over the ground under it: lowest and highest seen.
    low: f32,
    high: f32,
    body_touched: u64,
    trailer_touched: u64,
    /// Largest distance between the fifth wheel and the trailer's coupling point, metres.
    max_gap: f32,
    first_bad: Option<String>,
}

/// Runs a rig until `input` returns None. Returns the log and the hash.
#[allow(clippy::too_many_arguments)]
fn simulate(
    ground: &mut dyn Ground,
    rig: &Rig<'_>,
    kind: Kind,
    position: [f64; 3],
    heading: [f64; 2],
    mut input: impl FnMut(&TruckState) -> Option<Controls>,
    mut observe: impl FnMut(&TruckState, Option<&TrailerState>),
    health: &mut Health,
    mut timing: Option<&mut Vec<u32>>,
) -> (InputLog, u64) {
    let mut truck = wts_drive::truck::contact::from_env(Truck::new(rig.spec.clone(), Tuning::default(), position, heading)); // collision hook: OTS_COLLIDE=1 turns obstacles on
    if let Some((trailer, cargo)) = rig.trailer {
        truck.attach_trailer(trailer.clone(), cargo);
    }
    if matches!(kind, Kind::Circle | Kind::Lane) {
        // These hold or follow a road-wheel angle, so they steer like a steering wheel.
        truck.set_steering_mode(SteeringMode::Absolute);
    }
    let mut log = InputLog::new(TICK_HZ);
    let mut state = TruckState { position, ..TruckState::default() };
    while let Some(c) = input(&state) {
        let view = ground.view(truck.position(), state.velocity);
        let c = log.push(c);
        let before = allocations();
        let started = Instant::now();
        state = truck.tick(c, &view);
        let ns = started.elapsed().as_nanos();
        health.allocations += allocations() - before;
        health.ticks += 1;
        if let Some(t) = timing.as_deref_mut() {
            t.push(ns.min(u128::from(u32::MAX)) as u32);
        }
        let trailer = truck.trailer_state();
        let p = state.position;
        let finite = p.iter().all(|v| v.is_finite()) && state.velocity.iter().chain(&state.angular_velocity).chain(&state.orientation).all(|v| v.is_finite()) && state.rpm.is_finite();
        let height = view.cast([p[0], p[1] + 3.0, p[2]], [0.0, -1.0, 0.0], 50.0).map(|h| h.distance - 3.0);
        let mut bad = if !finite {
            Some("a value that is not finite")
        } else if height.is_none_or(|h| h < -0.3) {
            Some("fell through the ground")
        } else if height.is_some_and(|h| h > 3.0) || state.speed.abs() > 80.0 {
            Some("blew up (thrown off the ground or over 80 m/s)")
        } else {
            None
        };
        if let Some(t) = &trailer {
            let finite = t.position.iter().all(|v| v.is_finite()) && t.velocity.iter().chain(&t.angular_velocity).chain(&t.orientation).chain(&t.articulation).all(|v| v.is_finite());
            let up = (Quat::from_array(t.orientation) * Vec3::Y).y;
            if bad.is_none() {
                bad = if !finite {
                    Some("a trailer value that is not finite")
                } else if t.pivot_gap > 0.05 {
                    Some("the coupling pulled apart (over 5 cm)")
                } else if up < 0.5 {
                    Some("the trailer went over (leaning past 60 degrees)")
                } else {
                    None
                };
            }
            health.max_gap = health.max_gap.max(t.pivot_gap);
            health.trailer_touched += u64::from(t.flags & 1 != 0);
        }
        if let Some(h) = height {
            (health.low, health.high) = (health.low.min(h), health.high.max(h));
        }
        health.body_touched += u64::from(state.flags & 4 != 0);
        if let (Some(b), None) = (bad, &health.first_bad) {
            health.first_bad = Some(format!("{}, {kind:?} at {:.2} s: {b}", rig.name, state.tick as f32 / HZ as f32));
        }
        if bad.is_some() {
            break;
        }
        observe(&state, trailer.as_ref());
    }
    (log, truck.replay_hash().0)
}

/// Throttle that brings the rig to a speed and holds it there: a share of the
/// speed error plus its running sum, so a loaded rig reaches the speed too.
/// The sum only runs while the pedal is between its stops.
fn cruise(error: f32, base: f32, hold: &mut f32) -> f32 {
    let wanted = 0.5 * error + base + *hold;
    if (0.0..1.0).contains(&wanted) || (wanted >= 1.0 && error < 0.0) || (wanted < 0.0 && error > 0.0) {
        *hold = (*hold + 0.3 * error / HZ as f32).clamp(0.0, 1.0);
    }
    wanted.clamp(0.0, 1.0)
}

/// What the accelerate-then-brake run measured.
struct BrakeOut {
    t30: Option<f32>,
    t60: Option<f32>,
    d60: f64,
    shifts: usize,
    stopped: bool,
    d: f64,
    t: f32,
    g: f32,
    from: f32,
    yaw_dev: f32,
    min_ratio: f32,
    min_ratio_trailer: f32,
    /// Largest angle between truck and trailer while braking, degrees.
    max_fold: f32,
    /// Mean of the tires' viscous slip force over the stop, as a share of the weight.
    viscous_g: f64,
}

/// Level strip: full throttle to 60 mph, then full brake to a stop.
fn brake_run(rig: &Rig<'_>, health: &mut Health, timing: Option<&mut Vec<u32>>) -> (BrakeOut, InputLog, u64) {
    let mut pad = Pad::new();
    let spec = rig.spec;
    let give_up = if rig.trailer.is_some() { 400 } else { 180 } * HZ;
    let (mut phase, mut done_tick) = (0, 0u64);
    let (mut brake_tick, mut brake_pos, mut brake_speed, mut brake_fwd) = (0u64, PAD_START, 0.0f32, Vec3::NEG_Z);
    let (mut stop_pos, mut stop_tick, mut yaw_dev, mut min_ratio) = (PAD_START, 0u64, 0.0f32, 1.0f32);
    let (mut t30, mut t60, mut d60, mut gear, mut shifts) = (None, None, 0.0f64, 0, 0usize);
    let (mut min_ratio_trailer, mut max_fold, mut viscous, mut braked) = (1.0f32, 0.0f32, 0.0f64, 0u32);
    let c_x = 0.1 * spec.physics.slip[0];
    let (log, hash) = simulate(
        &mut pad,
        rig,
        Kind::Brake,
        PAD_START,
        [0.0, -1.0],
        |s| {
            if phase == 0 && (s.speed >= 60.0 * MPH || s.tick > give_up) {
                phase = 1;
            }
            if phase == 1 && s.speed < 0.05 {
                (phase, done_tick) = (2, s.tick);
            }
            match phase {
                0 => Some(Controls { throttle: 1.0, ..Controls::default() }),
                1 => Some(Controls { brake: 1.0, ..Controls::default() }),
                _ => (s.tick < done_tick + HZ).then_some(Controls { brake: 1.0, ..Controls::default() }),
            }
        },
        |s, trailer| {
            if s.brake < 0.5 {
                let t = s.tick as f32 / HZ as f32;
                if s.gear != gear {
                    shifts += 1;
                    gear = s.gear;
                }
                if t30.is_none() && s.speed >= 30.0 * MPH {
                    t30 = Some(t);
                }
                if t60.is_none() && s.speed >= 60.0 * MPH {
                    (t60, d60) = (Some(t), dist(PAD_START, s.position));
                }
                // The state before the first braked tick is where braking starts.
                (brake_tick, brake_pos, brake_speed, brake_fwd) = (s.tick, s.position, s.speed, quat(s) * Vec3::NEG_Z);
            } else if s.speed.abs() >= 0.05 && stop_tick == 0 {
                stop_pos = s.position;
                yaw_dev = yaw_dev.max((quat(s) * Vec3::NEG_Z).dot(brake_fwd).clamp(-1.0, 1.0).acos().to_degrees());
                let mut force = 0.0f32;
                for i in 0..s.wheel_count as usize {
                    let r = spec.axles[i / 2].radius;
                    force += c_x * s.wheel_load[i] * (s.speed - s.wheel_speed[i] * r).abs();
                    if s.speed > 3.0 {
                        min_ratio = min_ratio.min(s.wheel_speed[i] * r / s.speed);
                    }
                }
                if let (Some(t), Some((ts, _))) = (trailer, rig.trailer) {
                    for i in 0..t.wheel_count as usize {
                        let r = ts.axles[i / 2].radius;
                        force += c_x * t.wheel_load[i] * (s.speed - t.wheel_speed[i] * r).abs();
                        if s.speed > 3.0 {
                            min_ratio_trailer = min_ratio_trailer.min(t.wheel_speed[i] * r / s.speed);
                        }
                    }
                    max_fold = max_fold.max(t.articulation[0].abs().to_degrees());
                }
                viscous += f64::from(force / (rig.mass * 9.81));
                braked += 1;
            } else if stop_tick == 0 {
                (stop_pos, stop_tick) = (s.position, s.tick);
            }
        },
        health,
        timing,
    );
    let d = dist(brake_pos, stop_pos);
    let out = BrakeOut {
        t30,
        t60,
        d60,
        shifts,
        stopped: stop_tick > 0,
        d,
        t: stop_tick.saturating_sub(brake_tick) as f32 / HZ as f32,
        g: if d > 0.0 { brake_speed * brake_speed / (2.0 * d as f32 * 9.81) } else { 0.0 },
        from: brake_speed,
        yaw_dev,
        min_ratio,
        min_ratio_trailer,
        max_fold,
        viscous_g: viscous / f64::from(braked.max(1)),
    };
    (out, log, hash)
}

/// What the circle run measured over the last 10 s of the turn.
struct CircleOut {
    n: u32,
    v: f64,
    lat_g: f64,
    held: f64,
    slide: f64,
    lean: f32,
    trailer_lean: f32,
    /// Mean angle between truck and trailer, degrees.
    fold: f64,
}

/// Level strip: 20 mph, then the steering held for a 30 m radius for 30 s.
fn circle_run(rig: &Rig<'_>, steer: f32, health: &mut Health, timing: Option<&mut Vec<u32>>) -> (CircleOut, InputLog, u64) {
    let mut pad = Pad::new();
    let target = 20.0 * MPH;
    let turn_tick = Cell::new(0u64);
    let mut hold = 0.0f32;
    let mut n = 0u32;
    let (mut sum_v, mut sum_yaw, mut min_up, mut sum_slide) = (0.0f64, 0.0f64, 1.0f32, 0.0f64);
    let (mut trailer_up, mut sum_fold) = (1.0f32, 0.0f64);
    let (log, hash) = simulate(
        &mut pad,
        rig,
        Kind::Circle,
        PAD_START,
        [0.0, -1.0],
        |s| {
            if turn_tick.get() == 0 && s.speed >= target {
                turn_tick.set(s.tick.max(1));
            }
            if s.tick > 240 * HZ || (turn_tick.get() > 0 && s.tick >= turn_tick.get() + 30 * HZ) {
                return None;
            }
            let throttle = cruise(target - s.speed, 0.1, &mut hold);
            Some(Controls { throttle, steer: if turn_tick.get() > 0 { steer } else { 0.0 }, ..Controls::default() })
        },
        |s, trailer| {
            let q = quat(s);
            min_up = min_up.min((q * Vec3::Y).y);
            if let Some(t) = trailer {
                trailer_up = trailer_up.min((Quat::from_array(t.orientation) * Vec3::Y).y);
            }
            // The last 10 s of the 30 s turn.
            if turn_tick.get() > 0 && s.tick >= turn_tick.get() + 20 * HZ {
                n += 1;
                sum_v += f64::from(s.speed);
                sum_yaw += f64::from(s.angular_velocity[1]);
                sum_slide += f64::from(Vec3::from(s.velocity).dot(q * Vec3::X));
                sum_fold += trailer.map_or(0.0, |t| f64::from(t.articulation[0].to_degrees()));
            }
        },
        health,
        timing,
    );
    let k = f64::from(n.max(1));
    let (v, yaw) = (sum_v / k, (sum_yaw / k).abs());
    let out = CircleOut {
        n,
        v,
        lat_g: v * yaw / 9.81,
        held: if yaw > 1e-6 { v / yaw } else { f64::INFINITY },
        slide: sum_slide / k,
        lean: min_up.clamp(-1.0, 1.0).acos().to_degrees(),
        trailer_lean: trailer_up.clamp(-1.0, 1.0).acos().to_degrees(),
        fold: sum_fold / k,
    };
    (out, log, hash)
}

/// Width of the lane change, metres (12 ft), and the time its path takes.
const LANE_SHIFT: f64 = 3.6576;
const LANE_SECONDS: f32 = 3.0;

/// What the lane change measured.
struct LaneOut {
    started: bool,
    /// Sideways distance from the new lane's line at the end, metres.
    end_error: f64,
    overshoot: f64,
    peak_g: f32,
    low_speed: f32,
    lean: f32,
    trailer_lean: f32,
    /// Largest angle between truck and trailer, and the one left at the end, degrees.
    max_fold: f32,
    end_fold: f32,
    /// Largest trailer yaw rate over the truck's.
    amplification: f32,
}

/// Level strip: 45 mph, then one lane to the left along a smooth 3 s path,
/// steered by a fixed look-ahead rule, and 9 s more to settle.
fn lane_run(rig: &Rig<'_>, steer_limit: f32, health: &mut Health, timing: Option<&mut Vec<u32>>) -> (LaneOut, InputLog, u64) {
    let mut pad = Pad::new();
    let target = 45.0 * MPH;
    let start_tick = Cell::new(0u64);
    let total = (LANE_SECONDS as u64 + 9) * HZ;
    let mut hold = 0.0f32;
    // Where the path is at a tick: sideways, metres from the start line (left is -X).
    let path = |tick: u64| {
        let u = f64::from(((tick - start_tick.get()) as f32 / HZ as f32 / LANE_SECONDS).clamp(0.0, 1.0));
        -LANE_SHIFT * u * u * (3.0 - 2.0 * u)
    };
    let (mut end_x, mut low_x, mut peak_g, mut low_speed) = (0.0f64, 0.0f64, 0.0f32, f32::MAX);
    let (mut min_up, mut trailer_up, mut max_fold, mut end_fold) = (1.0f32, 1.0f32, 0.0f32, 0.0f32);
    let (mut peak_truck, mut peak_trailer) = (0.0f32, 0.0f32);
    let (log, hash) = simulate(
        &mut pad,
        rig,
        Kind::Lane,
        PAD_START,
        [0.0, -1.0],
        |s| {
            if start_tick.get() == 0 && s.speed >= target {
                start_tick.set(s.tick.max(1));
            }
            if s.tick > 400 * HZ || (start_tick.get() > 0 && s.tick >= start_tick.get() + total) {
                return None;
            }
            let throttle = cruise(target - s.speed, 0.2, &mut hold);
            let mut steer = 0.0;
            if start_tick.get() > 0 {
                // Aim at the path 15 m ahead; steer by the heading error.
                let fwd = quat(s) * Vec3::NEG_Z;
                let heading = fwd.x.atan2(-fwd.z);
                let aim = ((path(s.tick + (15.0 / s.speed.max(5.0) * HZ as f32) as u64) - (s.position[0] - PAD_START[0])) / 15.0).atan() as f32;
                steer = (1.5 * (aim - heading)).clamp(-0.3, 0.3) / steer_limit;
            }
            Some(Controls { throttle, steer, ..Controls::default() })
        },
        |s, trailer| {
            if start_tick.get() == 0 || s.tick < start_tick.get() {
                return;
            }
            let x = s.position[0] - PAD_START[0];
            (end_x, low_x) = (x, low_x.min(x));
            peak_g = peak_g.max((s.speed * s.angular_velocity[1]).abs() / 9.81);
            low_speed = low_speed.min(s.speed);
            min_up = min_up.min((quat(s) * Vec3::Y).y);
            peak_truck = peak_truck.max(s.angular_velocity[1].abs());
            if let Some(t) = trailer {
                trailer_up = trailer_up.min((Quat::from_array(t.orientation) * Vec3::Y).y);
                end_fold = t.articulation[0].to_degrees();
                max_fold = max_fold.max(end_fold.abs());
                peak_trailer = peak_trailer.max(t.angular_velocity[1].abs());
            }
        },
        health,
        timing,
    );
    let out = LaneOut {
        started: start_tick.get() > 0,
        end_error: end_x + LANE_SHIFT,
        overshoot: (-LANE_SHIFT - low_x).max(0.0),
        peak_g,
        low_speed,
        lean: min_up.clamp(-1.0, 1.0).acos().to_degrees(),
        trailer_lean: trailer_up.clamp(-1.0, 1.0).acos().to_degrees(),
        max_fold,
        end_fold,
        amplification: if peak_truck > 0.0 { peak_trailer / peak_truck } else { 0.0 },
    };
    (out, log, hash)
}

fn quat(s: &TruckState) -> Quat {
    Quat::from_array(s.orientation)
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// One line of the result table.
struct Row {
    check: String,
    measured: String,
    limit: String,
    pass: Option<bool>,
}

fn row(check: impl Into<String>, measured: String, limit: &str, pass: Option<bool>) -> Row {
    Row { check: check.into(), measured, limit: limit.to_string(), pass }
}

/// The points of a bench route file and its map name.
fn route_points(path: &Path) -> Result<(Vec<[f64; 3]>, String)> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).with_context(|| path.display().to_string())?)?;
    let points: Vec<[f64; 3]> =
        v["points"].as_array().context("route has no points")?.iter().filter_map(|p| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?, p.get(2)?.as_f64()?])).collect();
    anyhow::ensure!(points.len() >= 2, "route has fewer than two points");
    Ok((points, v["map"].as_str().unwrap_or("usa").to_string()))
}

fn main() -> Result<()> {
    wts_trace::init("main");
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let cache = PathBuf::from(take(&mut args, "--cache").unwrap_or_else(|| "A:/dev/cache/wts-world".into()));
    let route_path = take(&mut args, "--route").map_or_else(|| repo.join("bench/route-ats-gate.json"), PathBuf::from);
    let truck_name = take(&mut args, "--truck").unwrap_or_else(|| "kenworth.w900".into());
    let chassis = take(&mut args, "--chassis").unwrap_or_else(|| "6x4_mid".into());
    let engine = take(&mut args, "--engine").unwrap_or_else(|| "isx15_550".into());
    let transmission = take(&mut args, "--transmission").unwrap_or_else(|| "18_speed_retarder".into());
    let workers: usize = take(&mut args, "--jobs").and_then(|a| a.parse().ok()).unwrap_or(0);
    let start_point: usize = take(&mut args, "--start-point").and_then(|a| a.parse().ok()).unwrap_or(0);

    let vfs = Arc::new(Vfs::open(Path::new(&game)).with_context(|| game.clone())?);
    let spec = TruckSpec::load(&vfs, &TruckChoice { truck: &truck_name, chassis: Some(&chassis), engine: Some(&engine), transmission: Some(&transmission) })
        .or_else(|_| TruckSpec::load(&vfs, &TruckChoice { truck: &truck_name, ..TruckChoice::default() }))?;
    println!("truck {} / {} / {} / {}", spec.truck, spec.chassis, spec.engine.name, spec.gearbox.name);
    println!(
        "  kerb mass {:.0} kg, wheelbase {:.2} m, engine {:.0} N m, idle {:.0}, limit {:.0} rpm, {} forward gears, final drive {:.2}, shift time {:.2} s",
        spec.mass_kg,
        spec.wheelbase(),
        spec.engine.torque_nm,
        spec.engine.rpm_idle,
        spec.engine.rpm_limit,
        spec.gearbox.forward.len(),
        spec.gearbox.final_drive,
        spec.gearbox.shift_time
    );
    for a in &spec.axles {
        println!(
            "  axle z {:+.2} m, half track {:.2} m, tire radius {:.3} m, {} kg, travel left {:.3} m{}{}{}",
            a.z,
            a.half_track,
            a.radius,
            a.kerb_load_kg,
            a.residual_travel,
            if a.steered { ", steered" } else { "" },
            if a.powered { ", powered" } else { "" },
            if a.dual { ", dual" } else { "" }
        );
    }
    for n in &spec.notes {
        println!("  note: {n}");
    }

    let trailer_spec = TrailerSpec::load(&vfs, &TrailerChoice::ATS_DRY_VAN)?;
    let (points, map_name) = route_points(&route_path)?;
    let shared = Shared { defs: Arc::new(WorldDefs::load(&vfs)), vfs, cook, cache, map: map_name };
    let mut rows: Vec<Row> = Vec::new();
    let mut recorded: Vec<Recorded> = Vec::new();
    let mut tick_ns: Vec<u32> = Vec::new();
    let mut health = Health { low: f32::MAX, high: f32::MIN, ..Health::default() };
    let mut probe = Truck::new(spec.clone(), Tuning::default(), PAD_START, [0.0, -1.0]);
    // The first tick of the process is counted on its own: one-time setup shows up there.
    let first_tick_allocations = {
        let view = Pad::new().world.view(PAD_START).expect("the strip is always loaded");
        let before = allocations();
        probe.tick(Controls::default(), &view);
        allocations() - before
    };
    println!("  mass on the road {:.0} kg (kerb, fuel, cabin)", probe.mass());
    println!("  fifth wheel at z {:+.2} m, {:.2} m up", spec.fifth_wheel[2], spec.fifth_wheel[1]);

    // The trailer, full to its weight limit and empty.
    let full = trailer_spec.max_cargo_kg();
    println!(
        "trailer {}: {:.0} kg empty, limit {:.0} kg (cargo up to {full:.0} kg), coupling point at z {:+.2} m, {:.2} m up",
        trailer_spec.chassis, trailer_spec.mass_kg, trailer_spec.gross_limit_kg, trailer_spec.kingpin[2], trailer_spec.kingpin[1]
    );
    for a in &trailer_spec.axles {
        println!("  axle z {:+.2} m, half track {:.2} m, tire radius {:.3} m, travel left {:.3} m{}", a.z, a.half_track, a.radius, a.residual_travel, if a.dual { ", dual" } else { "" });
    }
    for n in &trailer_spec.notes {
        println!("  note: {n}");
    }
    let rigs = [
        Rig { name: "no trailer", spec: &spec, trailer: None, mass: probe.mass() },
        Rig { name: "loaded trailer", spec: &spec, trailer: Some((&trailer_spec, full)), mass: probe.mass() + trailer_spec.mass_kg + full },
        Rig { name: "empty trailer", spec: &spec, trailer: Some((&trailer_spec, 0.0)), mass: probe.mass() + trailer_spec.mass_kg },
    ];
    let mut coupled = Truck::new(spec.clone(), Tuning::default(), PAD_START, [0.0, -1.0]);
    for rig in &rigs[1..] {
        coupled.attach_trailer(trailer_spec.clone(), rig.trailer.map_or(0.0, |t| t.1));
        println!("  {}: {:.0} kg on the road, {:.0} kg of it trailer and cargo, {:.0} kg on the fifth wheel at rest (lever rule)", rig.name, rig.mass, coupled.trailer_mass(), coupled.fifth_wheel_load());
    }
    let trailer_limits: Vec<(f32, f32)> = (0..trailer_spec.axles.len() * 2).filter_map(|i| coupled.trailer_suspension_limits(i)).collect();
    drop(coupled);

    // The map start: on the route, set down on the ground found under it.
    let mut map = Map::open(&shared, workers)?;
    let at = start_point.min(points.len() - 2);
    let (p0, p1) = (points[at], points[at + 1]);
    let heading = [p1[0] - p0[0], p1[2] - p0[2]];
    let ground_y = {
        let view = map.view(p0, [0.0; 3]);
        let hit = view.cast([p0[0], p0[1] + 30.0, p0[2]], [0.0, -1.0, 0.0], 200.0).context("no ground under the route start")?;
        p0[1] + 30.0 - f64::from(hit.distance)
    };
    let map_start = [p0[0], ground_y + 0.05, p0[2]];
    println!("route start: point {at} at ({:.1}, {:.1}, {:.1}), ground at y {:.2}", p0[0], p0[1], p0[2], ground_y);
    let limits: Vec<(f32, f32)> = (0..spec.axles.len() * 2).map(|i| probe.suspension_limits(i)).collect();

    // 1. Rest on the road.
    {
        let (mut settle_tick, mut at_2s, mut at_end) = (0u64, map_start, map_start);
        let (mut worst_margin, mut travel) = (f32::MAX, (f32::MAX, f32::MIN));
        let (log, hash) = simulate(
            &mut map,
            &rigs[0],
            Kind::Rest,
            map_start,
            heading,
            |s| (s.tick < 30 * HZ).then_some(Controls { parking_brake: true, ..Controls::default() }),
            |s, _| {
                if Vec3::from(s.velocity).length() > 0.01 {
                    settle_tick = s.tick;
                }
                if s.tick == 2 * HZ {
                    at_2s = s.position;
                }
                if s.tick >= 2 * HZ {
                    for (i, l) in limits.iter().enumerate() {
                        let x = s.suspension[i];
                        worst_margin = worst_margin.min(x.min(l.1 - x));
                        travel = (travel.0.min(x), travel.1.max(x));
                    }
                }
                at_end = s.position;
            },
            &mut health,
            Some(&mut tick_ns),
        );
        let settle = settle_tick as f32 / HZ as f32;
        let drift_cm = dist(at_2s, at_end) * 100.0;
        rows.push(row("rest: settles (speed under 1 cm/s for good)", format!("{settle:.2} s"), "<= 2 s", Some(settle <= 2.0)));
        rows.push(row(
            "rest: suspension inside its travel after 2 s",
            format!("{:.3} to {:.3} m, nearest limit {:.3} m away (design load at {:.3} m, fully compressed at {:.3} m, front)", travel.0, travel.1, worst_margin, limits[0].0, limits[0].1),
            "> 0 m from full droop and full compression",
            Some(worst_margin > 0.0),
        ));
        rows.push(row("rest: drift from 2 s to 30 s", format!("{drift_cm:.3} cm"), "< 1 cm", Some(drift_cm < 1.0)));
        recorded.push(Recorded { rig: 0, kind: Kind::Rest, on_map: true, position: map_start, heading, log, hash });
    }
    drop(map.finish());

    let radius = spec.axles.iter().find(|a| a.powered).map_or(0.5, |a| a.radius);
    let driven = spec.axles.iter().position(|a| a.powered).unwrap_or(0) * 2;

    // 2. Full throttle from rest to top speed, on the strip.
    {
        let mut pad = Pad::new();
        let launch = 2 * HZ;
        let (mut t30, mut t60, mut d60) = (None, None, 0.0f64);
        let mut launch_pos = PAD_START;
        let mut shifts: Vec<(f32, i32, i32)> = Vec::new();
        let (mut gear, mut max_slip, mut top, mut top_rpm, mut top_gear) = (0, 0.0f32, 0.0f32, 0.0f32, 0);
        let (mut sample, mut done, mut end_t) = (0.0f32, false, 0.0f32);
        // The launch: engine speed the tick before first gear is dropped, and the lowest in the first 3 s.
        let (mut last_rpm, mut drop_at, mut low_rpm) = (0.0f32, None, f32::MAX);
        let (log, hash) = simulate(
            &mut pad,
            &rigs[0],
            Kind::Straight,
            PAD_START,
            [0.0, -1.0],
            |s| {
                if s.tick < launch {
                    return Some(Controls { brake: 1.0, ..Controls::default() });
                }
                // Top speed: the speed gained less than 0.05 m/s over the last 10 s.
                if s.tick > launch && (s.tick - launch) % (10 * HZ) == 0 {
                    done = s.speed - sample < 0.05 || s.tick - launch >= 400 * HZ;
                    sample = s.speed;
                }
                (!done).then_some(Controls { throttle: 1.0, ..Controls::default() })
            },
            |s, _| {
                if s.tick == launch {
                    (launch_pos, gear) = (s.position, s.gear);
                }
                if s.tick <= launch {
                    last_rpm = s.rpm;
                    return;
                }
                let t = (s.tick - launch) as f32 / HZ as f32;
                end_t = t;
                if t < 3.0 {
                    low_rpm = low_rpm.min(s.rpm);
                    if drop_at.is_none() && gear > 0 && s.gear == 0 {
                        drop_at = Some((t, last_rpm));
                    }
                }
                last_rpm = s.rpm;
                if s.gear != gear {
                    shifts.push((t, gear, s.gear));
                    gear = s.gear;
                }
                if s.speed > 2.0 {
                    max_slip = max_slip.max((s.wheel_speed[driven] * radius - s.speed) / s.speed);
                }
                if t30.is_none() && s.speed >= 30.0 * MPH {
                    t30 = Some(t);
                }
                if t60.is_none() && s.speed >= 60.0 * MPH {
                    (t60, d60) = (Some(t), dist(launch_pos, s.position));
                }
                if s.speed > top {
                    (top, top_rpm, top_gear) = (s.speed, s.rpm, s.gear);
                }
            },
            &mut health,
            Some(&mut tick_ns),
        );
        println!("straight shifts: {}", shifts.iter().map(|(t, a, b)| format!("{a}>{b} at {t:.1} s")).collect::<Vec<_>>().join(", "));
        rows.push(row(
            "straight: 0 to 60 mph, full throttle, no trailer",
            match t60 {
                Some(t) => format!("{t:.1} s over {:.0} ft; 0 to 30 mph {:.1} s; {} shifts; peak drive-wheel slip over 2 m/s {:.0}%", d60 * FT, t30.unwrap_or(0.0), shifts.len(), max_slip * 100.0),
                None => "60 mph not reached".into(),
            },
            "reported",
            Some(t60.is_some()),
        ));
        rows.push(row(
            "straight: top speed",
            format!("{:.1} mph in gear {top_gear} at {top_rpm:.0} rpm, {end_t:.0} s after launch", top / MPH),
            "reported; speed gain under 0.05 m/s in 10 s",
            Some(end_t < 399.0),
        ));
        let idle = spec.engine.rpm_idle;
        rows.push(row(
            "launch: first gear dropped to neutral (spec 4.8 stopping rule against its anti-stall rule)",
            match drop_at {
                Some((t, rpm)) => format!(
                    "dropped at {t:.2} s with the engine at {rpm:.0} rpm; lowest in the first 3 s {low_rpm:.0} rpm; neutral rule fires under 0.8 x idle = {:.0} rpm, the clutch stops closing only at idle - 200 = {:.0} rpm",
                    0.8 * idle,
                    idle - 200.0
                ),
                None => format!("no drop; lowest engine speed in the first 3 s {low_rpm:.0} rpm (neutral rule under {:.0} rpm)", 0.8 * idle),
            },
            "reported",
            None,
        ));
        recorded.push(Recorded { rig: 0, kind: Kind::Straight, on_map: false, position: PAD_START, heading: [0.0, -1.0], log, hash });
    }

    // 3. Up to 60 mph, then full brake to a stop.
    {
        let (b, log, hash) = brake_run(&rigs[0], &mut health, Some(&mut tick_ns));
        rows.push(row(
            "brake: full brake from 60 mph to a stop, no trailer",
            format!(
                "{:.0} ft ({:.1} m) in {:.2} s from {:.1} mph; mean {:.2} g; heading change {:.2} deg; lowest wheel speed over road speed {:.2}",
                b.d * FT,
                b.d,
                b.t,
                b.from / MPH,
                b.g,
                b.yaw_dev,
                b.min_ratio
            ),
            "reported; stops, heading within 5 deg",
            Some(b.stopped && b.from >= 59.0 * MPH && b.yaw_dev < 5.0),
        ));
        recorded.push(Recorded { rig: 0, kind: Kind::Brake, on_map: false, position: PAD_START, heading: [0.0, -1.0], log, hash });

        // Where the deceleration comes from: the same stop with the tire's
        // viscous slip term (spec 5.3, c = 0.1 s/m x slip_*_factor) taken out.
        let mut no_slip_term = spec.clone();
        no_slip_term.physics.slip = [0.0, 0.0];
        let mut apart = Health { low: f32::MAX, high: f32::MIN, ..Health::default() };
        let (z, _, _) = brake_run(&Rig { name: "no viscous term", spec: &no_slip_term, ..rigs[0] }, &mut apart, None);
        let (mu_s, mu_k) = (Tuning::default().mu_static[0], Tuning::default().mu_kinetic[0]);
        rows.push(row(
            "brake: where the deceleration comes from (spec 5.3)",
            format!(
                "viscous slip term 0.1 s/m x load x slip speed: mean {:.2} g of the {:.2} g; the same stop with that term set to 0: {:.2} g over {:.0} ft (steady sliding in 5.3 gives {mu_k} to {mu_s} x load; the rest is the bristle term k x deflection: 5.2 sets the bristle's relaxing rate from the slip before the wheel solve, which under ABS is a fraction of the slip after it, so the deflection settles above the steady value)",
                b.viscous_g,
                b.g,
                z.g,
                z.d * FT
            ),
            "reported",
            None,
        ));
    }

    // 4. 20 mph, then a 30 m circle.
    let circle_steer = (spec.wheelbase() / 30.0).atan() / probe.steer_limit(0.0);
    {
        let (c, log, hash) = circle_run(&rigs[0], circle_steer, &mut health, Some(&mut tick_ns));
        rows.push(row(
            "circle: steering held for a 30 m radius at 20 mph, last 10 s of 30 s",
            format!(
                "{:.3} g lateral at {:.1} mph; radius held {:.1} m ({:.0} ft); sideways speed at the origin {:.2} m/s; most lean {:.1} deg",
                c.lat_g,
                c.v / f64::from(MPH),
                c.held,
                c.held * FT,
                c.slide,
                c.lean
            ),
            "reported; radius 30 m +/- 20 %, upright",
            Some(c.n > 0 && (c.held - 30.0).abs() < 6.0 && c.lean < 25.0),
        ));
        recorded.push(Recorded { rig: 0, kind: Kind::Circle, on_map: false, position: PAD_START, heading: [0.0, -1.0], log, hash });
    }

    // 5. The lane change, and every trailer scenario.
    for (index, rig) in rigs.iter().enumerate() {
        let name = rig.name;
        let pad_run = |kind, log, hash| Recorded { rig: index, kind, on_map: false, position: PAD_START, heading: [0.0, -1.0], log, hash };
        if let Some((trailer, _)) = rig.trailer {
            // Rest, coupled, on the strip.
            let (mut settle_tick, mut at_3s, mut at_end) = (0u64, PAD_START, PAD_START);
            let (mut worst_margin, mut travel) = (f32::MAX, (f32::MAX, f32::MIN));
            let (mut truck_kg, mut trailer_kg, mut pitch, mut gap) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let (log, hash) = simulate(
                &mut Pad::new(),
                rig,
                Kind::Rest,
                PAD_START,
                [0.0, -1.0],
                |s| (s.tick < 20 * HZ).then_some(Controls { parking_brake: true, ..Controls::default() }),
                |s, t| {
                    let Some(t) = t else { return };
                    if Vec3::from(s.velocity).length() > 0.01 || Vec3::from(t.velocity).length() > 0.01 {
                        settle_tick = s.tick;
                    }
                    if s.tick == 3 * HZ {
                        at_3s = s.position;
                    }
                    if s.tick >= 3 * HZ {
                        for (i, l) in limits.iter().enumerate() {
                            worst_margin = worst_margin.min(s.suspension[i].min(l.1 - s.suspension[i]));
                        }
                        for (i, l) in trailer_limits.iter().enumerate() {
                            let x = t.suspension[i];
                            worst_margin = worst_margin.min(x.min(l.1 - x));
                            travel = (travel.0.min(x), travel.1.max(x));
                        }
                        gap = gap.max(t.pivot_gap);
                    }
                    at_end = s.position;
                    truck_kg = s.wheel_load.iter().sum::<f32>() / 9.81;
                    trailer_kg = t.wheel_load.iter().sum::<f32>() / 9.81;
                    pitch = t.articulation[1].to_degrees();
                },
                &mut health,
                Some(&mut tick_ns),
            );
            let settle = settle_tick as f32 / HZ as f32;
            let drift_cm = dist(at_3s, at_end) * 100.0;
            rows.push(row(format!("{name}: rest coupled, settles (truck and trailer under 1 cm/s for good)"), format!("{settle:.2} s"), "<= 3 s", Some(settle <= 3.0)));
            rows.push(row(
                format!("{name}: rest coupled, suspension inside its travel after 3 s"),
                format!(
                    "nearest limit {worst_margin:.3} m away over all {} wheels; trailer wheels at {:.3} to {:.3} m (design {:.3} m, fully compressed {:.3} m)",
                    limits.len() + trailer_limits.len(),
                    travel.0,
                    travel.1,
                    trailer_limits[0].0,
                    trailer_limits[0].1
                ),
                "> 0 m from full droop and full compression",
                Some(worst_margin > 0.0),
            ));
            rows.push(row(
                format!("{name}: rest coupled, weight on the wheels at 20 s"),
                format!(
                    "truck wheels {truck_kg:.0} kg, trailer wheels {trailer_kg:.0} kg, together {:.0} kg of {:.0} kg; trailer pitch against the truck {pitch:+.2} deg; coupling points {:.1} mm apart at most",
                    truck_kg + trailer_kg,
                    rig.mass - rig.spec.physics.cabin_mass,
                    gap * 1000.0
                ),
                // The cabin's mass does not rest on the wheel springs (behavior spec `mass-and-centre` 5).
                "wheels carry the weight less the cabin within 1 %; coupling within 5 mm",
                Some(((truck_kg + trailer_kg) / (rig.mass - rig.spec.physics.cabin_mass) - 1.0).abs() < 0.01 && gap < 0.005),
            ));
            rows.push(row(format!("{name}: rest coupled, drift from 3 s to 20 s"), format!("{drift_cm:.3} cm"), "< 1 cm", Some(drift_cm < 1.0)));
            recorded.push(pad_run(Kind::Rest, log, hash));

            // Straight acceleration and braking.
            let (b, log, hash) = brake_run(rig, &mut health, Some(&mut tick_ns));
            rows.push(row(
                format!("{name}: 0 to 60 mph, full throttle"),
                match b.t60 {
                    Some(t) => format!("{t:.1} s over {:.0} ft; 0 to 30 mph {:.1} s; {} shifts", b.d60 * FT, b.t30.unwrap_or(0.0), b.shifts),
                    None => "60 mph not reached".into(),
                },
                "reported; reaches 60 mph",
                Some(b.t60.is_some()),
            ));
            rows.push(row(
                format!("{name}: full brake from 60 mph to a stop"),
                format!(
                    "{:.0} ft ({:.1} m) in {:.2} s from {:.1} mph; mean {:.2} g (viscous slip term {:.2} g of it); heading change {:.2} deg; most truck-trailer angle {:.2} deg; lowest wheel speed over road speed: truck {:.2}, trailer {:.2}",
                    b.d * FT,
                    b.d,
                    b.t,
                    b.from / MPH,
                    b.g,
                    b.viscous_g,
                    b.yaw_dev,
                    b.max_fold,
                    b.min_ratio,
                    b.min_ratio_trailer
                ),
                "reported; stops, heading within 5 deg, no jackknife (under 15 deg)",
                Some(b.stopped && b.from >= 59.0 * MPH && b.yaw_dev < 5.0 && b.max_fold < 15.0),
            ));
            recorded.push(pad_run(Kind::Brake, log, hash));

            // The 30 m circle.
            let (c, log, hash) = circle_run(rig, circle_steer, &mut health, Some(&mut tick_ns));
            let axle_z = trailer.axles.iter().map(|a| a.z).sum::<f32>() / trailer.axles.len() as f32;
            let reach = f64::from(axle_z - trailer.kingpin[2]);
            rows.push(row(
                format!("{name}: steering held for a 30 m radius at 20 mph, last 10 s of 30 s"),
                format!(
                    "{:.3} g lateral at {:.1} mph; radius held {:.1} m ({:.0} ft); truck-trailer angle {:.1} deg (a trailer {reach:.1} m from coupling to axles following without slip on this radius: {:.1} deg); most lean truck {:.1}, trailer {:.1} deg",
                    c.lat_g,
                    c.v / f64::from(MPH),
                    c.held,
                    c.held * FT,
                    c.fold.abs(),
                    (reach / c.held).min(1.0).asin().to_degrees(),
                    c.lean,
                    c.trailer_lean
                ),
                "reported; radius 30 m +/- 20 %, both upright (lean under 25 deg)",
                Some(c.n > 0 && (c.held - 30.0).abs() < 6.0 && c.lean < 25.0 && c.trailer_lean < 25.0),
            ));
            recorded.push(pad_run(Kind::Circle, log, hash));
        }

        let (l, log, hash) = lane_run(rig, probe.steer_limit(0.0), &mut health, Some(&mut tick_ns));
        rows.push(row(
            format!("{name}: lane change, 12 ft to the left in 3 s at 45 mph, then 9 s"),
            if l.started {
                format!(
                    "ends {:+.2} m from the new lane's line; overshoot {:.2} m; peak {:.2} g lateral; lowest speed {:.1} mph; most lean truck {:.1} deg{}",
                    l.end_error,
                    l.overshoot,
                    l.peak_g,
                    l.low_speed / MPH,
                    l.lean,
                    if rig.trailer.is_some() {
                        format!(", trailer {:.1} deg; most truck-trailer angle {:.1} deg, {:+.2} deg at the end; trailer yaw rate peak {:.2} x the truck's", l.trailer_lean, l.max_fold, l.end_fold, l.amplification)
                    } else {
                        String::new()
                    }
                )
            } else {
                "45 mph not reached".into()
            },
            "in the new lane within 0.3 m, upright (lean under 25 deg), trailer straight again within 1 deg",
            Some(l.started && l.end_error.abs() < 0.3 && l.lean < 25.0 && l.trailer_lean < 25.0 && l.end_fold.abs() < 1.0),
        ));
        recorded.push(pad_run(Kind::Lane, log, hash));
    }

    // Every tick of every run.
    rows.push(row(
        "no blow-up, no fall-through, coupling holds (every tick of every run)",
        match &health.first_bad {
            Some(b) => b.clone(),
            None => format!(
                "none; origin {:.3} to {:.3} m over the ground; truck body touched the ground on {} ticks, trailer body on {}; coupling points {:.1} mm apart at most",
                health.low,
                health.high,
                health.body_touched,
                health.trailer_touched,
                health.max_gap * 1000.0
            ),
        },
        "none, bodies never touch, coupling within 5 cm",
        Some(health.first_bad.is_none() && health.body_touched == 0 && health.trailer_touched == 0),
    ));
    rows.push(row(
        "heap allocations inside Truck::tick",
        format!("{} over {} ticks; the first tick of the process made {first_tick_allocations}", health.allocations, health.ticks),
        "0, the first tick included",
        Some(health.allocations == 0 && first_tick_allocations == 0),
    ));
    tick_ns.sort_unstable();
    let pick = |q: f64| f64::from(tick_ns[((tick_ns.len() - 1) as f64 * q) as usize]) / 1e6;
    rows.push(row(
        "tick cost, all runs",
        format!("median {:.4} ms, p99 {:.4} ms, worst {:.3} ms over {} ticks ({} Hz, {} sub-steps)", pick(0.5), pick(0.99), pick(1.0), tick_ns.len(), TICK_HZ, SUBSTEPS),
        "reported",
        None,
    ));

    // Replay with a different job pool (one worker): hashes must match bit for bit.
    let mut same = true;
    let mut hashes = Vec::new();
    {
        let mut map = Map::open(&shared, 1)?;
        let mut unused = Health::default();
        for r in &recorded {
            let mut player = InputPlayer::new(&r.log);
            let mut pad = Pad::new();
            let ground: &mut dyn Ground = if r.on_map { &mut map } else { &mut pad };
            let (_, hash) = simulate(ground, &rigs[r.rig], r.kind, r.position, r.heading, |_| player.next(), |_, _| {}, &mut unused, None);
            same &= hash == r.hash;
            hashes.push(hash);
        }
        drop(map.finish());
    }
    for (index, rig) in rigs.iter().enumerate() {
        let of_rig = |h: &dyn Fn(usize) -> u64| recorded.iter().enumerate().filter(|(_, r)| r.rig == index).map(|(i, _)| format!("{:016x}", h(i))).collect::<Vec<_>>().join(" ");
        let kinds = recorded.iter().filter(|r| r.rig == index).map(|r| format!("{:?}", r.kind).to_lowercase()).collect::<Vec<_>>().join(", ");
        println!("{} ({kinds}):", rig.name);
        println!("  recorded hashes:             {}", of_rig(&|i| recorded[i].hash));
        println!("  replayed hashes, one worker: {}", of_rig(&|i| hashes[i]));
    }
    rows.push(row(
        format!("replay hash: each of the {} logs replayed with a one-worker pool equals its recording", recorded.len()),
        if same { "identical".into() } else { "DIFFERENT".into() },
        "identical",
        Some(same),
    ));

    println!();
    println!("| Check | Measured | Limit | Result |");
    println!("|---|---|---|---|");
    let mut ok = true;
    for r in &rows {
        let result = match r.pass {
            Some(true) => "pass",
            Some(false) => {
                ok = false;
                "FAIL"
            }
            None => "-",
        };
        println!("| {} | {} | {} | {result} |", r.check, r.measured, r.limit);
    }
    let _ = sector_of;
    std::process::exit(i32::from(!ok));
}
