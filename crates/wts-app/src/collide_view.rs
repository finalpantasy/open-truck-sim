//! `ots play`'s side of truck-against-world collision: starts the obstacle
//! streamer, gives the simulation thread its tick with obstacles, and draws
//! the obstacle shapes near the truck as lines (key F8).
//!
//! `play.rs` calls in here at six places, each marked `collision hook`.
//! `OTS_COLLIDE=0` in the environment turns collisions off;
//! `OTS_COLLIDE_LINES=1` starts with the lines on (scripted runs have no keys).
//!
//! The lines: every edge of every obstacle triangle within reach of the truck,
//! as two thin crossed strips, in one chunk that is made again (on its own
//! thread) when the truck has
//! moved 40 m. Green: the game's own collision shapes (`.pmc`). Orange: walls
//! taken from the visible model. Blue: walls of models bent along a curve.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

use anyhow::Result;
use glam::{DVec3, Vec3};
use wts_cook::Store;
use wts_cook::blob::path_hash;
use wts_cook::mesh::{MeshInput, cook_mesh};
use wts_drive::truck::contact::{ContactReport, ContactTuning, Streamer};
use wts_drive::{CollisionView, Truck, TruckState};
use wts_formats::vfs::Vfs;
use wts_input::Controls;
use wts_render::{ChunkId, Renderer, SharedChunk, SharedMaterial, SharedMesh};
use wts_stream::{SectorId, WorldPos};
use wts_world::SectorBuilder;

static SHOW: AtomicBool = AtomicBool::new(false);
static OBSTACLES: OnceLock<Streamer> = OnceLock::new();
static REPORT: Mutex<ContactReport> = Mutex::new(ContactReport {
    ticks_touching: 0,
    ticks_missing: 0,
    most_contacts: 0,
    ticks_overflowed: 0,
    deepest: 0.0,
    hardest: 0.0,
    last_contacts: 0,
    last_depth: 0.0,
});

/// Lines are drawn for obstacles this far around the truck, metres, and at
/// most this many triangles (nearer ones win by shrinking the reach).
const REACH: f32 = 80.0;
const MOST: usize = 12_000;
const WIDTH: f32 = 0.03;

/// The obstacles around a world position, for a ray (the chase camera's pull-in). None before they are loading.
pub fn obstacles(pos: [f64; 3]) -> Option<wts_drive::truck::contact::ObstacleView> {
    Some(OBSTACLES.get()?.view(pos))
}

/// F8: lines on or off.
pub fn toggle() {
    SHOW.fetch_xor(true, Ordering::Relaxed);
}

/// The simulation thread's tick. Never waits for obstacles and does not allocate.
pub fn tick(truck: &mut Truck, c: Controls, view: &CollisionView) -> TruckState {
    let Some(obstacles) = OBSTACLES.get() else { return truck.tick(c, view) };
    let near = obstacles.view(truck.position());
    let mut report = REPORT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let before = std::mem::take(&mut report.hardest); // this tick's own hardest contact, for the damage hook
    let state = truck.tick_with_obstacles(c, view, &near, &ContactTuning::default(), &mut report);
    crate::damage_hook::note(report.hardest);
    report.hardest = report.hardest.max(before);
    state
}

/// The frame thread's part.
pub struct Collide {
    chunk: Option<ChunkId>,
    /// Where the lines on screen (or being made) were made for.
    built_at: Option<DVec3>,
    making: Option<JoinHandle<Lines>>,
    serial: u32,
    lines: usize,
}

/// Edges drawn, and the chunk that draws them (None when nothing is near).
type Lines = (usize, Option<(SectorId, SharedChunk)>);

impl Collide {
    pub fn start(builder: &SectorBuilder, vfs: &Arc<Vfs>, store_index: &Path) -> Result<Collide> {
        if std::env::var("OTS_COLLIDE").is_ok_and(|v| v == "0") {
            println!("collisions: off (OTS_COLLIDE=0)");
        } else {
            let _ = OBSTACLES.set(Streamer::start(builder.clone(), vfs.clone(), Arc::new(Store::open(store_index)?)));
        }
        // For scripted runs: the lines on from the start.
        SHOW.store(std::env::var("OTS_COLLIDE_LINES").is_ok_and(|v| v == "1"), Ordering::Relaxed);
        Ok(Collide { chunk: None, built_at: None, making: None, serial: 0, lines: 0 })
    }

    /// Once a frame: puts the lines up, moves them along or takes them down.
    /// The lines are made on their own thread; the frame never waits for them.
    pub fn frame(&mut self, renderer: &mut Renderer, pos: [f64; 3]) -> Result<()> {
        let show = SHOW.load(Ordering::Relaxed) && OBSTACLES.get().is_some();
        if self.making.as_ref().is_some_and(JoinHandle::is_finished) {
            let (lines, made) = self.making.take().and_then(|h| h.join().ok()).unwrap_or((0, None));
            if let Some(id) = self.chunk.take() {
                renderer.remove_chunk(id);
            }
            if let (true, Some((sector, chunk))) = (show, made) {
                self.chunk = Some(renderer.add_chunk_shared(sector, chunk)?);
                self.lines = lines;
            }
        }
        if !show {
            if let Some(id) = self.chunk.take() {
                renderer.remove_chunk(id);
            }
            self.built_at = None;
            return Ok(());
        }
        let here = DVec3::from(pos);
        if self.making.is_none() && self.built_at.is_none_or(|at| here.distance(at) >= 40.0) {
            self.built_at = Some(here);
            self.serial += 1;
            let serial = self.serial;
            self.making = Some(std::thread::Builder::new().name("collide lines".into()).spawn(move || lines(pos, serial))?);
        }
        Ok(())
    }

    /// The end-of-run lines of the report.
    pub fn summary(&self) {
        let Some(obstacles) = OBSTACLES.get() else { return };
        let loads = obstacles.loads();
        let r = *REPORT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        println!(
            "collisions: obstacles of {} sectors loaded ({} from the cache; {:.0} ms and {:.1} MiB in all); steps that touched an obstacle: {} (most contact points {}, deepest overlap {:.3} m, hardest {:.1} mph taken in a step); steps with a needed sector's obstacles not loaded: {}",
            loads.len(),
            loads.iter().filter(|l| l.cached).count(),
            loads.iter().map(|l| l.ms).sum::<f32>(),
            loads.iter().map(|l| l.bytes).sum::<usize>() as f64 / 1048576.0,
            r.ticks_touching,
            r.most_contacts,
            r.deepest,
            r.hardest * 2.236_936,
            r.ticks_missing
        );
        if self.lines > 0 {
            println!("collisions: the line view (F8) last drew {} edges", self.lines);
        }
    }
}

/// Makes the line chunk for the obstacles around `pos`.
fn lines(pos: [f64; 3], serial: u32) -> Lines {
    let here = DVec3::from(pos);
    let Some(obstacles) = OBSTACLES.get() else { return (0, None) };
    let view = obstacles.view(pos);
    // Triangles by kind, relative to the truck; a smaller reach when there are too many.
    let mut tris: [Vec<[Vec3; 3]>; 5] = Default::default();
    for reach in [REACH, 50.0, 30.0, 18.0] {
        tris.iter_mut().for_each(Vec::clear);
        for s in view.sectors() {
            let shift = (DVec3::from(s.origin) - here).as_vec3();
            let (lo, hi) = (Vec3::new(-reach, -20.0, -reach) - shift, Vec3::new(reach, 30.0, reach) - shift);
            s.query(lo, hi, &mut |kind, t| tris[kind as usize].push(t.map(|p| p + shift)));
        }
        if tris.iter().map(Vec::len).sum::<usize>() <= MOST {
            break;
        }
    }
    let edges: usize = tris.iter().map(|t| 3 * t.len()).sum();
    let tints = [[0.1, 1.0, 0.2], [1.0, 0.5, 0.05], [0.1, 0.6, 1.0], [1.0, 0.2, 0.8], [0.6, 0.6, 0.6]];
    let (mut meshes, mut materials) = (Vec::new(), Vec::new());
    for (kind, list) in tris.iter().enumerate() {
        if list.is_empty() {
            continue;
        }
        let (mut pos, mut nrm, mut uvs, mut idx): (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>) = Default::default();
        for t in list {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                let along = (b - a).normalize_or_zero();
                if along == Vec3::ZERO {
                    continue;
                }
                let u = along.any_orthonormal_vector();
                for side in [u, along.cross(u)] {
                    let base = pos.len() as u32;
                    let n = along.cross(side);
                    for p in [a - side * WIDTH, a + side * WIDTH, b + side * WIDTH, b - side * WIDTH] {
                        pos.push(p.to_array());
                        nrm.push(n.to_array());
                        uvs.push([0.0, 0.0]);
                    }
                    // Both faces.
                    idx.extend([base, base + 1, base + 2, base, base + 2, base + 3, base, base + 2, base + 1, base, base + 3, base + 2]);
                }
            }
        }
        let name = ["real", "visible", "bent", "coll", "coll-invis"][kind];
        materials.push(SharedMaterial { key: path_hash(&format!("/play/collide/{name}")), flags: 0, tint: tints[kind], texture: None, hidden: false, shading: Default::default() });
        meshes.push(SharedMesh { key: path_hash(&format!("/play/collide/{serial}/{name}")), data: Arc::new(cook_mesh(&[MeshInput { material: 0, part: 0, positions: &pos, normals: &nrm, uvs: &uvs, indices: &idx }])) });
    }
    if meshes.is_empty() {
        return (edges, None);
    }
    let count = meshes.len();
    let mut chunk = SharedChunk::new(meshes, materials, 1, count);
    let sector = WorldPos(here).sector();
    let i = chunk.instance((here - sector.origin()).as_vec3().to_array(), [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    for m in 0..count as u32 {
        chunk.draw(m, 0, i, m);
    }
    (edges, Some((sector, chunk)))
}

/// Samples static obstacle triangles around `center` (`[center - half_m, center + half_m]`)
/// at `step_m` resolution into a [`wts_freight::yard::YardGrid`].
pub fn sample_yard_grid(obs: &wts_drive::truck::contact::ObstacleView, center: [f64; 3], half_m: f64, step_m: f64) -> wts_freight::yard::YardGrid {
    let n = ((half_m * 2.0) / step_m).ceil().max(1.0) as usize;
    let origin_xz = [center[0] - half_m, center[2] - half_m];
    let mut blocked = vec![false; n * n];
    for sec in obs.sectors() {
        let lo = Vec3::new((origin_xz[0] - sec.origin[0]) as f32, (center[1] + 0.5 - sec.origin[1]) as f32, (origin_xz[1] - sec.origin[2]) as f32);
        let hi = Vec3::new((center[0] + half_m - sec.origin[0]) as f32, (center[1] + 4.0 - sec.origin[1]) as f32, (center[2] + half_m - sec.origin[2]) as f32);
        sec.query(lo, hi, &mut |_, tri| {
            if is_floor(&tri) {
                return;
            }
            let mut tlo = [f32::MAX; 2];
            let mut thi = [f32::MIN; 2];
            for v in tri {
                tlo[0] = tlo[0].min(v.x);
                tlo[1] = tlo[1].min(v.z);
                thi[0] = thi[0].max(v.x);
                thi[1] = thi[1].max(v.z);
            }
            let x0 = (((f64::from(tlo[0]) + sec.origin[0]) - origin_xz[0]) / step_m).floor().max(0.0) as usize;
            let x1 = (((f64::from(thi[0]) + sec.origin[0]) - origin_xz[0]) / step_m).ceil().min((n - 1) as f64) as usize;
            let z0 = (((f64::from(tlo[1]) + sec.origin[2]) - origin_xz[1]) / step_m).floor().max(0.0) as usize;
            let z1 = (((f64::from(thi[1]) + sec.origin[2]) - origin_xz[1]) / step_m).ceil().min((n - 1) as f64) as usize;
            for gz in z0..=z1 {
                for gx in x0..=x1 {
                    blocked[gz * n + gx] = true;
                }
            }
        });
    }
    wts_freight::yard::YardGrid::new(origin_xz, step_m, n, blocked)
}

/// The drive ground's steps on a yard grid's cells (`n` by `n` of `step_m` from `origin_xz`): a
/// cell is marked where the ground under its centre stands `GROUND_STEP_M` over a neighbour's
/// (posts, dock edges) or rises more than `GROUND_GRADE` over `GROUND_BASE_M` (a bank too steep to
/// drive up). A kerb is neither: a truck drives over one. These are drive ground, not obstacles
/// (Eddy's in Barstow lines its bays with 2.3 m posts above a 24-degree bank), so the obstacle
/// grid alone misses them. A hole in the drive ground (no ground under a cell and its eight
/// neighbours, in a stretch the ground closes round) is marked too: the truck would fall through it.
/// Rays start `GROUND_RAY_M` over `base_y`, so a roof a truck drives under is not ground. About 40 000 rays for a 100 m grid of half-metre cells: run it off the frame thread.
pub fn ground_steps(view: &CollisionView, origin_xz: [f64; 2], step_m: f64, n: usize, base_y: f64) -> Vec<bool> {
    const GROUND_STEP_M: f64 = 0.4;
    const GROUND_GRADE: f64 = 0.3;
    const GROUND_BASE_M: f64 = 2.0;
    const GROUND_RAY_M: f64 = 4.0;
    let top = base_y + GROUND_RAY_M;
    let heights: Vec<f64> = (0..n * n)
        .map(|i| {
            let (gx, gz) = (i % n, i / n);
            let (x, z) = (origin_xz[0] + (gx as f64 + 0.5) * step_m, origin_xz[1] + (gz as f64 + 0.5) * step_m);
            view.cast([x, top, z], [0.0, -1.0, 0.0], 2.0 * GROUND_RAY_M as f32 + 8.0).map_or(f64::NAN, |h| top - f64::from(h.distance))
        })
        .collect();
    // A hole in the drive ground: no ground under a cell and the eight around it, in a stretch without ground
    // that the ground closes round (one that runs to the grid's edge is land outside the drive ground, open
    // as before). Elegrid's lot at 9:1 has one 12 by 11 m east of the load place; the truck fell through it.
    let mut outside = vec![false; n * n];
    let mut todo: Vec<usize> = (0..n * n).filter(|&i| (i % n == 0 || i % n == n - 1 || i / n == 0 || i / n == n - 1) && heights[i].is_nan()).collect();
    while let Some(i) = todo.pop() {
        if std::mem::replace(&mut outside[i], true) {
            continue;
        }
        let (gx, gz) = (i % n, i / n);
        let next = [(gx > 0).then(|| i - 1), (gx + 1 < n).then(|| i + 1), (gz > 0).then(|| i - n), (gz + 1 < n).then(|| i + n)];
        todo.extend(next.into_iter().flatten().filter(|&j| heights[j].is_nan() && !outside[j]));
    }
    let hole = |gx: usize, gz: usize| {
        gx > 0 && gz > 0 && gx + 1 < n && gz + 1 < n && !outside[gz * n + gx] && (gz - 1..=gz + 1).all(|z| (gx - 1..=gx + 1).all(|x| heights[z * n + x].is_nan()))
    };
    let far = ((GROUND_BASE_M / step_m).round() as usize).max(1);
    // The heights `k` cells away along x and z, both ways, where the grid has them.
    let around = |gx: usize, gz: usize, k: usize| {
        [(gx >= k).then(|| gz * n + gx - k), (gx + k < n).then(|| gz * n + gx + k), (gz >= k).then(|| (gz - k) * n + gx), (gz + k < n).then(|| (gz + k) * n + gx)]
            .into_iter()
            .flatten()
            .map(|j| heights[j])
    };
    (0..n * n)
        .map(|i| {
            let (gx, gz, h) = (i % n, i / n, heights[i]);
            hole(gx, gz) || !h.is_nan() && (around(gx, gz, 1).any(|o| o < h - GROUND_STEP_M) || around(gx, gz, far).any(|o| o < h - GROUND_GRADE * GROUND_BASE_M))
        })
        .collect()
}

/// Samples a [`wts_freight::yard::YardGrid`] from the active obstacle streamer, if loaded.
#[allow(dead_code)]
pub fn yard_grid(center: [f64; 3], half_m: f64, step_m: f64) -> Option<wts_freight::yard::YardGrid> {
    let obs = OBSTACLES.get()?.view_complete(center);
    Some(sample_yard_grid(&obs, center, half_m, step_m))
}

/// Like [`yard_grid`], with a cell marked only where a triangle passes through it (points on the
/// triangle closer together than a cell) instead of everywhere under the triangle's box: a fence
/// running at a slant stays as thin as it is. For cells finer than a fence panel is long.
pub fn yard_grid_fine(center: [f64; 3], half_m: f64, step_m: f64) -> Option<wts_freight::yard::YardGrid> {
    let obs = OBSTACLES.get()?.view_complete(center);
    let n = ((half_m * 2.0) / step_m).ceil().max(1.0) as usize;
    let origin_xz = [center[0] - half_m, center[2] - half_m];
    let mut blocked = vec![false; n * n];
    for sec in obs.sectors() {
        let lo = Vec3::new((origin_xz[0] - sec.origin[0]) as f32, (center[1] + 0.5 - sec.origin[1]) as f32, (origin_xz[1] - sec.origin[2]) as f32);
        let hi = Vec3::new((center[0] + half_m - sec.origin[0]) as f32, (center[1] + 4.0 - sec.origin[1]) as f32, (center[2] + half_m - sec.origin[2]) as f32);
        sec.query(lo, hi, &mut |_, tri| {
            if is_floor(&tri) {
                return;
            }
            let (a, b, c) = (tri[0], tri[1], tri[2]);
            let m = ((f64::from((b - a).length().max((c - a).length())) / (step_m * 0.5)).ceil() as usize).clamp(1, 256);
            for i in 0..=m {
                for j in 0..=(m - i) {
                    let p = a + (b - a) * (i as f32 / m as f32) + (c - a) * (j as f32 / m as f32);
                    let gx = ((f64::from(p.x) + sec.origin[0] - origin_xz[0]) / step_m).floor();
                    let gz = ((f64::from(p.z) + sec.origin[2] - origin_xz[1]) / step_m).floor();
                    if gx >= 0.0 && gz >= 0.0 && (gx as usize) < n && (gz as usize) < n {
                        blocked[gz as usize * n + gx as usize] = true;
                    }
                }
            }
        });
    }
    Some(wts_freight::yard::YardGrid::new(origin_xz, step_m, n, blocked))
}

/// A triangle facing up more than 45 degrees: ground a truck drives on. The game's `coll` parts
/// hold the drive surface of a prefab as well as its walls (spec item-collision-and-curves 9.2);
/// the yard grids want what blocks a truck, and the ground's own steps come from `ground_steps`.
pub fn is_floor(tri: &[Vec3; 3]) -> bool {
    let n = (tri[1] - tri[0]).cross(tri[2] - tri[0]);
    n.y.abs() > 0.7 * n.length()
}
