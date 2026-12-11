//! Drives the truck into the world's obstacles and reports what happened.
//!
//! ```text
//! collide_test [--game DIR] [--cook DIR] [--cache DIR] [--map NAME] [--truck NAME] [--radius M] [NAME:X,Z ...]
//! ```
//!
//! Around each spot (default: Barstow) it looks in the obstacle set and the
//! ground for a building wall, a pole, a rail to meet at 15 degrees and a kerb,
//! each with a clear, level run-up, and drives at them: the truck alone at
//! 30 mph into the wall, the pole and the rail, at 10 mph over the kerb, and
//! with a loaded trailer into the wall. The driver keeps the throttle down for
//! 3 s after the first touch. Every run is made twice and its replay hash
//! compared. Heap allocations inside the tick are counted, ticks are timed.
//!
//! Exit code 0 when every run passes, 1 otherwise. Ends itself after 540 s.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rapier3d::math::{Rotation as Quat, Vector as Vec3};
use wts_cook::Store;
use wts_drive::collision::{CollisionView, CollisionWorld, SectorCollision, sector_of};
use wts_drive::truck::contact::{ContactReport, ContactTuning, ObstacleView, Streamer};
use wts_drive::{TICK_HZ, TrailerChoice, TrailerSpec, Truck, TruckChoice, TruckSpec, Tuning};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_input::Controls;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::SectorBuilder;
use wts_world::collide::SectorCollide;

const MPH: f32 = 0.44704;
const HZ: u64 = TICK_HZ as u64;
/// Clear run-up wanted in front of a target, metres, and the room behind the
/// start that a trailer needs.
const RUN: f32 = 75.0;
const BEHIND: f32 = 20.0;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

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

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

/// Ground and obstacles around one spot. Positions are metres from `o`.
struct World {
    jobs: Jobs,
    builder: SectorBuilder,
    store: Arc<Store>,
    ground: CollisionWorld,
    streamer: Streamer,
    /// Obstacles that are always there (the test pad), in place of the map's.
    fixed: Option<ObstacleView>,
    o: [f64; 3],
}

impl World {
    fn at(&self, p: Vec3) -> [f64; 3] {
        [self.o[0] + f64::from(p.x), self.o[1] + f64::from(p.y), self.o[2] + f64::from(p.z)]
    }

    fn rel(&self, p: [f64; 3]) -> Vec3 {
        Vec3::new((p[0] - self.o[0]) as f32, (p[1] - self.o[1]) as f32, (p[2] - self.o[2]) as f32)
    }

    /// The ground for a tick at `pos`; waits for sectors still loading.
    fn ground_view(&mut self, pos: [f64; 3]) -> CollisionView {
        loop {
            if let Some(v) = self.ground.view(pos) {
                return v;
            }
            for id in self.ground.missing(pos).collect::<Vec<_>>() {
                let b = self.builder.clone();
                self.ground.submit(&self.jobs, id, Some(self.store.clone()), move || b.build(id).map(Arc::new));
            }
            std::thread::sleep(Duration::from_millis(2));
            self.ground.poll();
        }
    }
}

/// What the finders look at: the ground and the obstacle sectors near a spot.
struct Scene<'a> {
    w: &'a World,
    ground: CollisionView,
    sectors: Vec<Arc<SectorCollide>>,
}

impl Scene<'_> {
    fn height(&self, x: f32, z: f32) -> Option<f32> {
        let from = self.w.at(Vec3::new(x, 60.0, z));
        self.ground.cast(from, [0.0, -1.0, 0.0], 200.0).map(|h| 60.0 - h.distance)
    }

    /// Obstacle triangles whose box touches the box `lo..hi`.
    fn triangles(&self, lo: Vec3, hi: Vec3, f: &mut dyn FnMut([Vec3; 3])) {
        for s in &self.sectors {
            let shift = Vec3::new((s.origin[0] - self.w.o[0]) as f32, (s.origin[1] - self.w.o[1]) as f32, (s.origin[2] - self.w.o[2]) as f32);
            s.query((lo - shift).to_array().into(), (hi - shift).to_array().into(), &mut |_, t| {
                let t = t.map(|p| Vec3::from(p.to_array()) + shift);
                let (a, b) = (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]));
                if a.cmple(hi).all() && b.cmpge(lo).all() {
                    f(t);
                }
            });
        }
    }

    /// Walks from `start` along `dir` a metre at a time. Returns how far the
    /// way is level and free for a truck, and the middle of what blocks it.
    fn march(&self, start: Vec3, dir: Vec3, len: f32, step_up: f32) -> (f32, Option<Vec3>) {
        let mut last = None;
        let mut s = 0.0;
        while s <= len {
            let p = start + dir * s;
            let Some(g) = self.height(p.x, p.z) else { return (s, None) };
            if last.is_some_and(|l: f32| (g - l).abs() > step_up) {
                return (s, None);
            }
            last = Some(g);
            let mut hit = None;
            self.triangles(Vec3::new(p.x - 1.7, g + 0.6, p.z - 1.7), Vec3::new(p.x + 1.7, g + 3.6, p.z + 1.7), &mut |t| hit = hit.or(Some((t[0] + t[1] + t[2]) / 3.0)));
            if hit.is_some() {
                return (s, hit);
            }
            s += 1.0;
        }
        (len, None)
    }
}

#[derive(Clone, Copy)]
struct Site {
    /// Where the truck starts (on the ground) and which way it looks.
    start: Vec3,
    dir: Vec3,
    /// Along `dir` from the start: where the target is first met.
    reach: f32,
    /// The target's middle and size, for the report.
    middle: Vec3,
    size: Vec3,
    /// For a rail: its direction along the ground.
    along: Vec3,
}

fn inside(p: Vec3, lo: Vec3, hi: Vec3, pad: f32) -> bool {
    p.cmpge(lo - pad).all() && p.cmple(hi + pad).all()
}

/// Placed obstacles as boxes (metres from the spot), nearest to the spot first.
fn boxes(scene: &Scene<'_>, radius: f32) -> Vec<(Vec3, Vec3, u32)> {
    let mut out = Vec::new();
    for s in &scene.sectors {
        let shift = Vec3::new((s.origin[0] - scene.w.o[0]) as f32, (s.origin[1] - scene.w.o[1]) as f32, (s.origin[2] - scene.w.o[2]) as f32);
        for p in s.placed() {
            let (lo, hi) = (Vec3::from(p.min) + shift, Vec3::from(p.max) + shift);
            let c = (lo + hi) * 0.5;
            if c.x.hypot(c.z) < radius {
                out.push((lo, hi, p.kind));
            }
        }
    }
    out.sort_by(|a, b| {
        let d = |v: &(Vec3, Vec3, u32)| ((v.0 + v.1) * 0.5).length_squared();
        d(a).total_cmp(&d(b))
    });
    out
}

/// A head-on run at a box that passes `fits`. With `face`, what is met must
/// stand across the whole width of the truck (a wall, not a post or an edge).
fn find_head_on(scene: &Scene<'_>, all: &[(Vec3, Vec3, u32)], face: bool, fits: impl Fn(Vec3, f32, u32) -> bool) -> Option<Site> {
    for &(lo, hi, kind) in all {
        let (c, size) = ((lo + hi) * 0.5, hi - lo);
        let Some(g) = scene.height(c.x, c.z) else { continue };
        if !fits(size, lo.y - g, kind) {
            continue;
        }
        let r = 0.5 * size.x.hypot(size.z);
        for k in 0..24 {
            let a = k as f32 * std::f32::consts::TAU / 24.0;
            let dir = Vec3::new(a.sin(), 0.0, a.cos());
            let across = Vec3::new(-dir.z, 0.0, dir.x);
            let back = c - dir * (r + RUN + BEHIND);
            let (free, hit) = scene.march(back, dir, r + RUN + BEHIND + 2.0, 0.12);
            if free < RUN + BEHIND - 8.0 || !hit.is_some_and(|h| inside(h, lo, hi, 0.6)) {
                continue;
            }
            let at = back + dir * (free + 0.5);
            let Some(g) = scene.height((at - dir * 3.0).x, (at - dir * 3.0).z) else { continue };
            let stands = |side: f32| {
                let p = at + across * side;
                let mut n = 0;
                scene.triangles(Vec3::new(p.x - 0.9, g + 0.8, p.z - 0.9), Vec3::new(p.x + 0.9, g + 2.6, p.z + 0.9), &mut |_| n += 1);
                n > 0
            };
            if face && ![-1.2, -0.6, 0.0, 0.6, 1.2].into_iter().all(stands) {
                continue;
            }
            let start = back + dir * BEHIND;
            let y = scene.height(start.x, start.z)?;
            return Some(Site { start: Vec3::new(start.x, y, start.z), dir, reach: free - BEHIND, middle: c, size, along: Vec3::ZERO });
        }
    }
    None
}

/// A long low thin thing (a stretch of rail, fence or low wall), met at 15 degrees.
fn find_rail(scene: &Scene<'_>, all: &[(Vec3, Vec3, u32)]) -> Option<Site> {
    let (mut low, mut thin, mut nearest) = (0, 0, 0.0f32);
    // A low rail first; where the spot has none, any straight upright face.
    let found = find_rail_in(scene, all, 1.8, &mut low, &mut thin, &mut nearest).or_else(|| find_rail_in(scene, all, 60.0, &mut low, &mut thin, &mut nearest));
    if found.is_none() {
        println!("  rails: {low} stretches of the right height, {thin} of them thin and straight, longest clear run toward one {nearest:.0} m");
    }
    found
}

fn find_rail_in(scene: &Scene<'_>, all: &[(Vec3, Vec3, u32)], tallest: f32, low: &mut u32, thin: &mut u32, nearest: &mut f32) -> Option<Site> {
    for &(lo, hi, _) in all {
        if (hi - lo).x.max((hi - lo).z) < 4.0 {
            continue;
        }
        let mut pts: Vec<Vec3> = Vec::new();
        scene.triangles(lo, hi, &mut |t| pts.extend(t.iter().filter(|p| inside(**p, lo, hi, 0.01))));
        // A stretch of it: the points within 5 m of one of a few of its points.
        for seed in pts.iter().step_by((pts.len() / 12).max(1)) {
            let near: Vec<Vec3> = pts.iter().copied().filter(|p| (p.x - seed.x).hypot(p.z - seed.z) < 5.0).collect();
            let Some(g) = scene.height(seed.x, seed.z) else { continue };
            let top = near.iter().map(|p| p.y).fold(f32::MIN, f32::max) - g;
            if near.len() < 6 || !(0.6..=tallest).contains(&top) {
                continue;
            }
            // Its direction: the main axis of its points on the ground plane.
            let mean = near.iter().copied().sum::<Vec3>() / near.len() as f32;
            let (mut xx, mut xz, mut zz) = (0.0, 0.0, 0.0);
            for p in &near {
                let d = *p - mean;
                xx += d.x * d.x;
                xz += d.x * d.z;
                zz += d.z * d.z;
            }
            let a = 0.5 * (2.0 * xz).atan2(xx - zz);
            let along = Vec3::new(a.cos(), 0.0, a.sin());
            let across = Vec3::new(-along.z, 0.0, along.x);
            let rms = (near.iter().map(|p| (*p - mean).dot(across).powi(2)).sum::<f32>() / near.len() as f32).sqrt();
            let thick = near.iter().map(|p| (*p - mean).dot(across).abs()).fold(0.0, f32::max);
            let long = near.iter().map(|p| (*p - mean).dot(along).abs()).fold(0.0, f32::max);
            *low += 1;
            if rms > 0.3 || thick > 1.2 || long < 3.5 {
                continue;
            }
            // Not something the ground has too (a raised island the wheels would climb).
            let beside = |s: f32| scene.height((mean + across * s).x, (mean + across * s).z);
            let (Some(on), Some(left), Some(right)) = (beside(0.0), beside(-2.5), beside(2.5)) else { continue };
            if (on - left).abs() > 0.2 || (on - right).abs() > 0.2 {
                continue;
            }
            *thin += 1;
            for (way, side) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
                let turn = 15f32.to_radians() * side;
                let f = along * way;
                let dir = Vec3::new(f.x * turn.cos() - f.z * turn.sin(), 0.0, f.x * turn.sin() + f.z * turn.cos());
                let back = Vec3::new(mean.x, 0.0, mean.z) - dir * (RUN + BEHIND);
                let (free, hit) = scene.march(back, dir, RUN + BEHIND + 4.0, 0.12);
                let met = hit.is_some_and(|h| (h.x - mean.x).hypot(h.z - mean.z) < 12.0);
                if met {
                    *nearest = nearest.max(free);
                }
                if free >= RUN + BEHIND - 14.0 && met {
                    let start = back + dir * BEHIND;
                    let y = scene.height(start.x, start.z)?;
                    return Some(Site { start: Vec3::new(start.x, y, start.z), dir, reach: free - BEHIND, middle: mean, size: Vec3::new(2.0 * long, top, 2.0 * thick), along });
                }
            }
        }
    }
    None
}

/// A step up in the ground of 8 to 22 cm with level ground on both sides.
fn find_kerb(scene: &Scene<'_>, radius: f32) -> Option<Site> {
    const CELL: f32 = 0.5;
    let n = (2.0 * radius / CELL) as i32;
    let h: Vec<f32> = (0..n * n).map(|i| scene.height((i % n) as f32 * CELL - radius, (i / n) as f32 * CELL - radius).unwrap_or(f32::NAN)).collect();
    let at = |x: i32, z: i32| if x < 0 || z < 0 || x >= n || z >= n { f32::NAN } else { h[(z * n + x) as usize] };
    let mut best: Option<(f32, Site)> = None;
    for z in 0..n {
        for x in 0..n {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (low, high) = (at(x, z), at(x + dx, z + dz));
                let step = high - low;
                if !(0.08..=0.22).contains(&step) {
                    continue;
                }
                // Level for 4 m before and 3 m after, and the same step 1.5 m to each side.
                let level = (1..=8).all(|k| (at(x - dx * k, z - dz * k) - low).abs() < 0.04) && (2..=7).all(|k| (at(x + dx * k, z + dz * k) - high).abs() < 0.05);
                let wide = [-3, 3].iter().all(|s| (at(x + dz * s, z + dx * s) - low).abs() < 0.04 && (at(x + dx + dz * s, z + dz + dx * s) - high).abs() < 0.05);
                if !level || !wide {
                    continue;
                }
                let edge = Vec3::new(x as f32 * CELL - radius, low, z as f32 * CELL - radius);
                let far = edge.x.hypot(edge.z);
                if best.as_ref().is_some_and(|b| b.0 <= far) {
                    continue;
                }
                let dir = Vec3::new(dx as f32, 0.0, dz as f32);
                let back = edge - dir * (35.0 + BEHIND);
                let (free, hit) = scene.march(back, dir, 35.0 + BEHIND + 14.0, 0.25);
                if hit.is_none() && free >= 35.0 + BEHIND + 14.0 {
                    let start = back + dir * BEHIND;
                    if let Some(y) = scene.height(start.x, start.z) {
                        best = Some((far, Site { start: Vec3::new(start.x, y, start.z), dir, reach: 35.0, middle: edge, size: Vec3::new(0.0, step, 0.0), along: Vec3::ZERO }));
                    }
                }
            }
        }
    }
    best.map(|b| b.1)
}

/// The made-up test pad: level ground far from the map with a wall (20 m wide,
/// 4 m tall), a post (0.3 m square, 6 m tall) and a rail (0.8 m tall, 200 m
/// long), each 100 m from where its run starts.
const PAD: SectorId = SectorId::new(200, 200);

type Runs = [(&'static str, Option<Site>, f32, bool, bool); 5];

fn pad_sites(world: &mut World) -> Runs {
    let origin = [f64::from(PAD.x) * 4000.0, 0.0, f64::from(PAD.z) * 4000.0];
    world.o = [origin[0] + 2000.0, 0.0, origin[2] + 2000.0];
    let flat = [[0.0, 0.0, 0.0], [4000.0, 0.0, 0.0], [4000.0, 0.0, 4000.0], [0.0, 0.0, 4000.0]];
    world.ground.insert(SectorCollision::from_triangles(PAD, origin, &flat, &[[0, 2, 1], [0, 3, 2]]));
    let (mut v, mut t): (Vec<[f32; 3]>, Vec<[u32; 3]>) = (Vec::new(), Vec::new());
    let mut quad = |a: [f32; 3], b: [f32; 3], top: f32| {
        let n = v.len() as u32;
        v.extend([[a[0] + 2000.0, a[1], a[2] + 2000.0], [b[0] + 2000.0, b[1], b[2] + 2000.0], [b[0] + 2000.0, top, b[2] + 2000.0], [a[0] + 2000.0, top, a[2] + 2000.0]]);
        t.extend([[n, n + 1, n + 2], [n, n + 2, n + 3]]);
    };
    quad([-10.0, 0.0, -100.0], [10.0, 0.0, -100.0], 4.0);
    let c = [[99.85, -100.15], [100.15, -100.15], [100.15, -99.85], [99.85, -99.85]];
    for i in 0..4 {
        quad([c[i][0], 0.0, c[i][1]], [c[(i + 1) % 4][0], 0.0, c[(i + 1) % 4][1]], 6.0);
    }
    quad([200.0, 0.0, -60.0], [200.0, 0.0, -260.0], 0.8);
    world.fixed = Some(ObstacleView::of(&[Arc::new(SectorCollide::from_triangles(PAD, origin, &v, &t))]));
    let turn = 15f32.to_radians();
    let ahead = Vec3::NEG_Z;
    let site = |start: Vec3, dir: Vec3, middle: Vec3, size: Vec3, along: Vec3| Some(Site { start, dir, reach: 100.0, middle, size, along });
    let wall = site(Vec3::ZERO, ahead, Vec3::new(0.0, 2.0, -100.0), Vec3::new(20.0, 4.0, 0.0), Vec3::ZERO);
    let pole = site(Vec3::new(100.0, 0.0, 0.0), ahead, Vec3::new(100.0, 3.0, -100.0), Vec3::new(0.3, 6.0, 0.3), Vec3::ZERO);
    let rail = site(Vec3::new(200.0 - 100.0 * turn.sin(), 0.0, 0.0), Vec3::new(turn.sin(), 0.0, -turn.cos()), Vec3::new(200.0, 0.4, -100.0 * turn.cos()), Vec3::new(0.0, 0.8, 200.0), Vec3::Z);
    [("wall, head on", wall, 30.0, false, false), ("post, head on", pole, 30.0, false, false), ("rail at 15 degrees", rail, 30.0, false, false), ("rail at 15 degrees, with trailer", rail, 30.0, false, true), ("wall, with trailer", wall, 30.0, false, true)]
}

#[derive(Debug, Clone, Copy, Default)]
struct Out {
    /// Speed at the last tick before the first touch (or before the kerb), m/s.
    before: f32,
    /// Speed half a second after the first touch, and at the end.
    after: f32,
    end: f32,
    /// How far the truck went on along its line after the first touch, metres.
    went_on: f32,
    touched: u64,
    report: ContactReport,
    /// Lowest of the chassis' up axis' vertical part (1 is upright).
    upright: f32,
    trailer_upright: f32,
    /// Highest the chassis origin got over the ground, metres.
    lift: f32,
    /// Heading change, degrees, and the largest fifth-wheel gap, metres.
    turned: f32,
    gap: f32,
    /// Slowest forward speed after the kerb was reached.
    slowest: f32,
    finite: bool,
    hash: u64,
    ticks: u64,
    allocations: u64,
    end_at: [f64; 3],
}

#[allow(clippy::too_many_arguments)]
fn run(world: &mut World, spec: &TruckSpec, trailer: Option<(&TrailerSpec, f32)>, site: &Site, speed: f32, kerb: bool, tick_ns: &mut Vec<u32>, touch_ns: &mut Vec<u32>) -> Out {
    let tuning = ContactTuning::default();
    let trace = std::env::var("COLLIDE_TRACE").is_ok();
    if trace {
        println!("  run: start {:.1?} dir {:.2?} reach {:.1} target {:.1?} size {:.1?}", site.start.to_array(), site.dir.to_array(), site.reach, site.middle.to_array(), site.size.to_array());
    }
    let mut truck = Truck::new(spec.clone(), Tuning::default(), world.at(site.start + Vec3::Y * 0.03), [f64::from(site.dir.x), f64::from(site.dir.z)]);
    if let Some((t, cargo)) = trailer {
        truck.attach_trailer(t.clone(), cargo);
    }
    let mut out = Out { upright: 1.0, trailer_upright: 1.0, slowest: f32::MAX, finite: true, ..Out::default() };
    let mut report = ContactReport::default();
    let mut first: Option<(u64, f32)> = None;
    let (mut last_speed, mut travel, mut last_over) = (0.0f32, 0.0f32, 0.0f32);
    for tick in 0..90 * HZ {
        let pos = truck.position();
        let view = world.ground_view(pos);
        let obstacles: ObstacleView = world.fixed.clone().unwrap_or_else(|| world.streamer.view_complete(pos));
        let throttle = if first.is_some() { 1.0 } else { ((speed - last_speed) * 0.8).clamp(0.0, 1.0) };
        let before = ALLOCATIONS.with(Cell::get);
        let touching = report.ticks_touching;
        let started = Instant::now();
        let s = truck.tick_with_obstacles(Controls { throttle, ..Controls::default() }, &view, &obstacles, &tuning, &mut report);
        let ns = started.elapsed().as_nanos().min(u128::from(u32::MAX)) as u32;
        out.allocations += ALLOCATIONS.with(Cell::get) - before;
        tick_ns.push(ns);
        let touched = report.ticks_touching > touching;
        if touched {
            touch_ns.push(ns);
        }
        out.ticks += 1;
        let p = world.rel(s.position);
        let rot = Quat::from_array(s.orientation);
        travel = (p - site.start).dot(site.dir);
        out.finite &= s.position.iter().all(|v| v.is_finite()) && s.velocity.iter().chain(&s.angular_velocity).all(|v| v.is_finite());
        if !out.finite {
            break;
        }
        out.upright = out.upright.min((rot * Vec3::Y).y);
        // Height over the ground under the truck. A sample that jumps 2 m in one
        // tick is the ray finding another layer of ground (a gap, a bridge edge),
        // not the truck: it is left out.
        if let Some(h) = view.cast([s.position[0], s.position[1] + 3.0, s.position[2]], [0.0, -1.0, 0.0], 50.0) {
            let over = h.distance - 3.0;
            if (over - last_over).abs() < 2.0 {
                out.lift = out.lift.max(over);
                last_over = over;
            }
        }
        if let Some(t) = truck.trailer_state() {
            out.trailer_upright = out.trailer_upright.min((Quat::from_array(t.orientation) * Vec3::Y).y);
            out.gap = out.gap.max(t.pivot_gap);
        }
        let forward = rot * Vec3::NEG_Z;
        out.turned = forward.x.atan2(forward.z).to_degrees() - site.dir.x.atan2(site.dir.z).to_degrees();
        if kerb {
            // Speed before: 5 m short of the kerb. Done 12 m past it.
            if travel < site.reach - 5.0 - 3.0 {
                out.before = s.speed;
            } else {
                out.slowest = out.slowest.min(s.speed);
            }
            if travel > site.reach + 12.0 {
                break;
            }
        } else {
            match first {
                None if touched => first = Some((tick, travel)),
                None => out.before = s.speed,
                Some((t0, at)) => {
                    out.went_on = out.went_on.max(travel - at);
                    if tick == t0 + HZ / 2 {
                        out.after = s.speed;
                    }
                    if tick >= t0 + 3 * HZ {
                        break;
                    }
                }
            }
            if first.is_none() && travel > site.reach + 25.0 {
                break;
            }
        }
        if trace && tick % 30 == 0 {
            println!("    t {:5.1} s side {:+.2} m travel {:6.1} m speed {:5.1} mph y {:+.2} up {:.3} contacts {} depth {:.3} missing {}", tick as f32 / HZ as f32, (p - site.start).dot(Vec3::new(-site.dir.z, 0.0, site.dir.x)), travel, s.speed / MPH, p.y, (rot * Vec3::Y).y, report.last_contacts, report.last_depth, report.ticks_missing);
        }
        last_speed = s.speed;
    }
    out.end = last_speed;
    out.touched = report.ticks_touching;
    out.report = report;
    out.hash = truck.replay_hash().0;
    out.end_at = truck.position();
    let _ = travel;
    out
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(540));
        eprintln!("collide_test: hard deadline of 540 s reached, stopping");
        std::process::exit(3);
    });
    wts_trace::init("main");
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let cache = PathBuf::from(take(&mut args, "--cache").unwrap_or_else(|| "A:/dev/cache/wts-world".into()));
    let map = take(&mut args, "--map").unwrap_or_else(|| "usa".into());
    let truck_name = take(&mut args, "--truck").unwrap_or_else(|| "kenworth.w900".into());
    let no_pad = args.iter().position(|a| a == "--no-pad").map(|i| args.remove(i)).is_some();
    let radius: f32 = take(&mut args, "--radius").and_then(|a| a.parse().ok()).unwrap_or(250.0);
    let mut spots: Vec<(String, f64, f64)> = args.iter().filter_map(|a| a.split_once(':')).filter_map(|(n, p)| p.split_once(',').and_then(|(x, z)| Some((n.to_string(), x.parse().ok()?, z.parse().ok()?)))).collect();
    if spots.is_empty() {
        spots.push(("barstow".into(), -95851.8, 12555.4));
    }
    if !no_pad {
        spots.insert(0, ("pad".into(), 0.0, 0.0));
    }

    let vfs = Arc::new(Vfs::open(Path::new(&game)).with_context(|| game.clone())?);
    let spec = TruckSpec::load(&vfs, &TruckChoice { truck: &truck_name, chassis: Some("6x4_mid"), engine: Some("isx15_550"), transmission: Some("18_speed_retarder") }).or_else(|_| TruckSpec::load(&vfs, &TruckChoice { truck: &truck_name, ..TruckChoice::default() }))?;
    let trailer_spec = TrailerSpec::load(&vfs, &TrailerChoice::ATS_DRY_VAN)?;
    println!("truck {} / {}, {:.0} kg; trailer with 20,000 kg of cargo for the trailer run", spec.truck, spec.chassis, spec.mass_kg);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let index = cook.join("index.wtsi");
    let jobs = Jobs::new(0);
    let builder = SectorBuilder::new(vfs.clone(), defs, &index, &jobs, &map, &cache)?;
    let store = Arc::new(wts_cook::open(&index)?);
    let streamer = Streamer::start(builder.clone(), vfs.clone(), store.clone());
    let known: Vec<SectorId> = builder.sectors().collect();
    let mut ground = CollisionWorld::new();
    ground.set_known(known.iter().copied().chain([PAD]));
    let mut world = World { jobs, builder, store, ground, streamer, o: [0.0; 3], fixed: None };

    let (mut tick_ns, mut touch_ns): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());
    let (mut failed, mut allocations, mut ticks) = (0, 0u64, 0u64);
    let mut table = vec!["| spot | run | target | speed before | 0.5 s after | at the end | went on | deepest overlap | most contact points | upright (1 = level) | lift | same hash twice | verdict |".to_string(), "|---|---|---|---|---|---|---|---|---|---|---|---|---|".to_string()];
    for (name, x, z) in &spots {
        let sites: Runs = if name == "pad" { pad_sites(&mut world) } else {
        world.fixed = None;
        let view = world.ground_view([*x, 0.0, *z]);
        let y = view.cast([*x, 4000.0, *z], [0.0, -1.0, 0.0], 8000.0).map_or(0.0, |h| 4000.0 - f64::from(h.distance));
        world.o = [*x, y, *z];
        // The obstacle sectors around the spot.
        let r = f64::from(radius) + 120.0;
        let (lo, hi) = (sector_of(x - r, z - r), sector_of(x + r, z + r));
        let ids: Vec<SectorId> = (lo.x..=hi.x).flat_map(|sx| (lo.z..=hi.z).map(move |sz| SectorId::new(sx, sz))).filter(|id| known.contains(id)).collect();
        let waited = Instant::now();
        world.streamer.view_complete(world.o);
        let mut sectors = Vec::new();
        for id in &ids {
            while world.streamer.sector(*id).is_none() && waited.elapsed() < Duration::from_secs(60) {
                // The loader follows the point it is asked about.
                let c = [f64::from(id.x) * 4000.0 + 2000.0, 0.0, f64::from(id.z) * 4000.0 + 2000.0];
                world.streamer.view([c[0].clamp(x - r, x + r), 0.0, c[2].clamp(z - r, z + r)]);
                std::thread::sleep(Duration::from_millis(5));
            }
            sectors.extend(world.streamer.sector(*id));
        }
        world.streamer.view(world.o);
        for l in world.streamer.loads().iter().filter(|l| ids.contains(&l.id)) {
            println!("{name}: obstacles of sector {} {}: {:.1} ms ({}), {:.2} MiB, {} triangles", l.id.x, l.id.z, l.ms, if l.cached { "from the cache" } else { "built" }, l.bytes as f64 / 1048576.0, l.triangles);
        }
        {
            let scene = Scene { w: &world, ground: view, sectors };
            let all = boxes(&scene, radius);
            let wall = find_head_on(&scene, &all, true, |size, base, kind| kind != 0 && size.y >= 3.5 && size.x.min(size.z) >= 5.0 && size.x.max(size.z) >= 9.0 && base < 0.5);
            let pole = find_head_on(&scene, &all, false, |size, base, _| size.x.max(size.z) <= 0.7 && size.y >= 2.5 && base < 0.6);
            let rail = find_rail(&scene, &all);
            let kerb = find_kerb(&scene, radius.min(150.0));
            println!("{name}: {} placed obstacles within {radius} m", all.len());
            [("wall, head on", wall, 30.0, false, false), ("pole, head on", pole, 30.0, false, false), ("rail or wall face at 15 degrees", rail, 30.0, false, false), ("kerb", kerb, 10.0, true, false), ("wall, with trailer", wall, 30.0, false, true)]
        }
        };
        for (label, site, mph, kerb, with_trailer) in sites {
            let Some(site) = site else {
                println!("{name}: no place found for: {label}");
                table.push(format!("| {name} | {label} | none found with a clear run-up | | | | | | | | | | not run |"));
                continue;
            };
            let trailer = with_trailer.then_some((&trailer_spec, 20_000.0));
            let a = run(&mut world, &spec, trailer, &site, mph * MPH, kerb, &mut tick_ns, &mut touch_ns);
            let b = run(&mut world, &spec, trailer, &site, mph * MPH, kerb, &mut Vec::new(), &mut Vec::new());
            let same = a.hash == b.hash && a.end_at == b.end_at;
            allocations += a.allocations + b.allocations;
            ticks += a.ticks + b.ticks;
            let stood = a.finite && a.upright > 0.9 && a.trailer_upright > 0.9 && a.lift < 0.35 && a.gap < 0.05;
            let ok = same
                && stood
                && if kerb {
                    a.touched == 0 && a.slowest > 1.0 && a.end > 1.0
                } else if site.along != Vec3::ZERO {
                    // Deflected along the rail, not through it: still on its side.
                    let across = Vec3::new(-site.along.z, 0.0, site.along.x);
                    let side = |p: Vec3| (p - site.middle).dot(across);
                    a.touched > 0 && side(world.rel(a.end_at)) * side(site.start) > 0.0 && a.report.deepest < 0.6
                } else {
                    a.touched > 0 && a.went_on < 1.5 && a.after.abs() < 0.5 * a.before && a.report.deepest < 0.6
                };
            failed += usize::from(!ok);
            let m = world.at(site.middle);
            table.push(format!(
                "| {name} | {label} | {:.1} x {:.1} x {:.1} m at {:.0}, {:.0} | {:.1} mph | {:.1} mph | {:.1} mph | {:.2} m{} | {:.3} m | {} | {:.3}{} | {:.2} m | {} | {} |",
                site.size.x,
                site.size.y,
                site.size.z,
                m[0],
                m[2],
                a.before / MPH,
                if kerb { a.slowest / MPH } else { a.after / MPH },
                a.end / MPH,
                a.went_on,
                if site.along != Vec3::ZERO { format!(", turned {:+.0} deg", a.turned) } else { String::new() },
                a.report.deepest,
                a.report.most_contacts,
                a.upright,
                if with_trailer { format!(", trailer {:.3}, coupling gap {:.3} m", a.trailer_upright, a.gap) } else { String::new() },
                a.lift,
                if same { "yes" } else { "NO" },
                if ok { "pass" } else { "FAIL" },
            ));
        }
    }
    println!();
    for line in &table {
        println!("{line}");
    }
    println!("(kerb rows: the second speed column is the slowest speed while crossing; \"went on\" is not measured)");
    let stat = |v: &mut Vec<u32>| {
        v.sort_unstable();
        if v.is_empty() { (0.0, 0.0, 0.0) } else { (v.iter().map(|n| f64::from(*n)).sum::<f64>() / v.len() as f64 / 1e6, f64::from(v[(v.len() - 1) * 99 / 100]) / 1e6, f64::from(v[v.len() - 1]) / 1e6) }
    };
    let (all, touch) = (stat(&mut tick_ns), stat(&mut touch_ns));
    println!("tick with collisions on: mean {:.4} ms, p99 {:.4} ms, worst {:.3} ms over {} ticks", all.0, all.1, all.2, tick_ns.len());
    println!("ticks that touched an obstacle: mean {:.4} ms, p99 {:.4} ms, worst {:.3} ms over {} ticks", touch.0, touch.1, touch.2, touch_ns.len());
    println!("heap allocations inside the tick: {allocations} over {ticks} ticks");
    failed += usize::from(allocations != 0);
    println!("{}", if failed == 0 { "COLLIDE PASS" } else { "COLLIDE FAIL" });
    std::process::exit(i32::from(failed != 0));
}
