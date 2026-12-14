//! World collision from sector packages.
//!
//! Each sector becomes one static triangle mesh in sector-local `f32`
//! (relative to the sector's `f64` origin), built on a background job and
//! swapped in by [`CollisionWorld::poll`], which only moves an `Arc`.
//!
//! What goes in: the ground a truck can stand on. That is every mesh the
//! world build generates (roads, terrain, kerbs, sidewalks, prefab ground)
//! and the placed models whose path names ground ([`GROUND_MODEL_WORDS`]:
//! prefabs, bridges, tunnels). Triangles steeper than [`MAX_SLOPE_COS`] are
//! left out, so walls and rails are not ground. Buildings, signs, plants and
//! traffic are not in yet.
//!
//! Determinism: a tick only ever sees the sectors [`CollisionWorld::view`]
//! returns for the truck's position, which is a fixed set (the sectors within
//! [`REACH`] of it) and is only handed out when every one of them is loaded.
//! Until then the simulation does not tick. So the result of a ray never
//! depends on when a background build finished or on how many workers ran.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use rapier3d::math::Vector;
use rapier3d::parry::query::{Ray, RayCast};
use rapier3d::parry::shape::TriMesh;
use wts_cook::blob::MeshView;
use wts_cook::{CookedMesh, Decoder, Store, Submesh, Vertex};
use wts_jobs::{Handle, Jobs};
use wts_stream::SectorId;
use wts_world::{SectorDraw, SectorPackage};

/// Edge of a sector, metres (the SCS grid, as `wts_stream` documents it).
pub const SECTOR_SIZE: f64 = 4000.0;

/// A tick needs every sector whose square comes within this distance of the
/// truck. Items are built whole by the sector that owns their anchor, so a
/// road or terrain piece can reach this far into a neighbor.
pub const REACH: f64 = 500.0;

/// Models with one of these in their path are ground.
pub const GROUND_MODEL_WORDS: [&str; 5] = ["/prefab", "bridge", "overpass", "tunnel", "/road"];

/// Whether a placed model is ground: its path has one of [`GROUND_MODEL_WORDS`] and it is not a
/// decal. A decal is a flat stain laid at one height over ground that slopes away under it:
/// `/model/props/road/dirt_decal_big_01.pmd` (45 m by 29 m) lies on a parking lot at Barstow
/// (-96227.8, 24.2, 12139.4) and reaches 23 m out over the street, which is 2.1 m lower. As ground
/// it was a ledge across the lane that threw a truck at 53 mph 11 m into the air.
pub fn is_ground_model(path: &str) -> bool {
    // `/prefab/tollgate/` models are props with their own collision file, no ground: the yard gate at the re_train gate
    // (-102306, 17527) has bases 1.2 m over the lane that were ground and launched the truck.
    GROUND_MODEL_WORDS.iter().any(|w| path.contains(w)) && !path.contains("decal") && !path.contains("/tollgate/")
}

/// Triangles whose normal is further than this from vertical are not ground
/// (cosine; 0.35 is about 70 degrees).
pub const MAX_SLOPE_COS: f32 = 0.35;

/// The one place that reads a generated mesh out of a package. The mesh is
/// the package's shared decode (`SectorPackage::shared_mesh`): when the
/// drawing chunk of the same sector holds it, it is not decoded again.
fn with_generated_mesh(pkg: &SectorPackage, mesh: u32, f: &mut dyn FnMut(&[Vertex], &[u32], &[Submesh])) -> Option<Arc<CookedMesh>> {
    let m = pkg.shared_mesh(pkg.generated_index(mesh)?);
    f(&m.vertices, &m.indices, &m.submeshes);
    Some(m)
}

/// Where a ray met the ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// Distance along the ray, metres.
    pub distance: f32,
    /// Unit normal, facing against the ray.
    pub normal: [f32; 3],
    /// Uid of the road or prefab map item whose ground was hit, 0 for any other ground (gps-complete.md 15.1).
    pub item: u64,
}

/// Edge of a ground tile, metres. A sector's ground is cut into tiles by the
/// centre of each triangle, and each tile has its own triangle tree, so the
/// trees are built side by side on the workers (one tree for a whole sector
/// was a single job of 1 to 3 s: docs/threads.md). The cut depends on the
/// triangles alone, never on the number of workers.
const TILE: f32 = 250.0;
/// Tiles along one side of the grid, and how many of them lie below the
/// sector's corner (items reach into the neighbours). Triangles further out
/// go to the edge tiles.
const GRID: i32 = 32;
const GRID_LOW: i32 = 8;
const NO_TILE: u16 = u16::MAX;

/// Decoded generated meshes a ground build keeps alive until it ends, so the
/// drawing job of the same sector finds them (and the other way round), bytes.
const HOLD_BYTES: usize = 256 << 20;

struct Tile {
    mesh: TriMesh,
    min: [f32; 3],
    max: [f32; 3],
    cell: u16,
    /// The map item of the tile's triangles as runs: (first triangle, item uid), first ascending from 0.
    items: Box<[(u32, u64)]>,
}

impl Tile {
    /// The item uid of triangle `t`.
    fn item(&self, t: u32) -> u64 {
        let i = self.items.partition_point(|r| r.0 <= t);
        i.checked_sub(1).map_or(0, |i| self.items[i].1)
    }
}

/// Runs of equal items over `items` in order: (first index, item).
fn runs(items: impl Iterator<Item = u64>) -> Box<[(u32, u64)]> {
    let mut out: Vec<(u32, u64)> = Vec::new();
    for (i, it) in items.enumerate() {
        if out.last().is_none_or(|r| r.1 != it) {
            out.push((i as u32, it));
        }
    }
    out.into_boxed_slice()
}

/// The collision of one sector.
pub struct SectorCollision {
    pub id: SectorId,
    /// The sector's minimum corner at height 0, world frame.
    pub origin: [f64; 3],
    /// In cell order.
    tiles: Vec<Tile>,
    /// The tile of each grid cell, or `NO_TILE`. Empty when the sector is one tree.
    cells: Vec<u16>,
    /// How far a tile reaches past its own cell at most, metres.
    pad: f32,
    min: [f32; 3],
    max: [f32; 3],
    pub triangles: u32,
    /// Wall time of the build, milliseconds (for reports only).
    pub build_ms: f32,
}

#[derive(Default)]
struct Soup {
    vertices: Vec<Vector>,
    indices: Vec<[u32; 3]>,
    /// Per triangle: its map item ([`Hit::item`]).
    items: Vec<u64>,
    /// Triangles whose model-space vertices all lie higher than this are no ground (roofs of yard buildings); 0 means no limit.
    roof_y: f32,
}

/// Model-space height over which a triangle of a `/prefab/depots/` model is no ground: a loading shed's roof 5.3 m over the
/// Coastline Mining yard (-98002, 9850) was ground and a staging truck drove onto it (job 10 seed 1), while the same models
/// hold the yard floor (road service at -95892, 13108: without them a truck fell through). The 1.2 m platform and mound beside it (borax mine, -98061, 9818) stalled staging trucks; 0.45 m keeps the floors (0.3 dropped a yard floor: a truck fell through at -95626, 13155) and lets all of
/// jobs 10:1, 34:1 and 10:2 deliver (1.0 to 1.5 each left one of them stuck: cutting a mound halfway leaves a lip).
pub const DEPOT_ROOF_Y: f32 = 0.45;

fn cell_of(x: f32, z: f32) -> u16 {
    let c = |v: f32| ((v / TILE).floor() as i32 + GRID_LOW).clamp(0, GRID - 1);
    (c(z) * GRID + c(x)) as u16
}

impl Soup {
    /// Adds the top-level triangles of one submesh placed at an instance.
    fn add(&mut self, vertices: &[Vertex], indices: &[u32], sub: &Submesh, local: [f32; 3], basis: [[f32; 3]; 3], item: u64) {
        let lod = sub.lods[0];
        let Some(idx) = indices.get(lod.first_index as usize..(lod.first_index + lod.index_count) as usize) else { return };
        // Indices count from the submesh's first vertex; a mesh that counts
        // from the start of the vertex array is told apart by its range.
        let local_indices = idx.iter().all(|&i| i < sub.vertex_count);
        let base = if local_indices { sub.vertex_base as usize } else { 0 };
        let count = if local_indices { sub.vertex_count as usize } else { vertices.len() };
        let Some(verts) = vertices.get(base..base + count) else { return };
        let (bx, by, bz) = (Vector::from(basis[0]), Vector::from(basis[1]), Vector::from(basis[2]));
        let first = self.vertices.len() as u32;
        self.vertices.extend(verts.iter().map(|v| Vector::from(local) + bx * v.pos[0] + by * v.pos[1] + bz * v.pos[2]));
        for t in idx.chunks_exact(3) {
            if t.iter().any(|&i| i as usize >= count) {
                continue;
            }
            if self.roof_y > 0.0 && t.iter().all(|&i| verts[i as usize].pos[1] > self.roof_y) {
                continue;
            }
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| self.vertices[(first + i) as usize]);
            let n = (b - a).cross(c - a);
            let len = n.length();
            if len > 1e-6 && n.y.abs() >= MAX_SLOPE_COS * len {
                self.indices.push([first + t[0], first + t[1], first + t[2]]);
                self.items.push(item);
            }
        }
    }

    /// The triangle trees. `whole`: one tree for the sector, as before the
    /// tiles (the check in `examples/ground_par.rs` compares rays against it).
    /// With `jobs` the tiles' trees are built on the workers; the result is
    /// the same either way.
    fn finish(self, id: SectorId, origin: [f64; 3], started: Instant, jobs: Option<&Jobs>, whole: bool) -> SectorCollision {
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
        for t in &self.indices {
            for &i in t {
                let p = self.vertices[i as usize].to_array();
                for k in 0..3 {
                    min[k] = min[k].min(p[k]);
                    max[k] = max[k].max(p[k]);
                }
            }
        }
        let triangles = self.indices.len() as u32;
        let done = |tiles: Vec<Tile>, cells: Vec<u16>, pad: f32| SectorCollision { id, origin, tiles, cells, pad, min, max, triangles, build_ms: started.elapsed().as_secs_f32() * 1000.0 };
        if self.indices.is_empty() {
            return done(Vec::new(), Vec::new(), 0.0);
        }
        if whole {
            let items = runs(self.items.iter().copied());
            let tiles = TriMesh::new(self.vertices, self.indices).ok().map(|mesh| Tile { mesh, min, max, cell: 0, items }).into_iter().collect();
            return done(tiles, Vec::new(), 0.0);
        }
        // Triangles sorted by cell, in the order they came within a cell.
        let (vertices, indices) = (&self.vertices, &self.indices);
        let cells_n = (GRID * GRID) as usize;
        let keys: Vec<u16> = indices
            .iter()
            .map(|t| {
                let c = (vertices[t[0] as usize] + vertices[t[1] as usize] + vertices[t[2] as usize]) / 3.0;
                cell_of(c.x, c.z)
            })
            .collect();
        let mut start = vec![0u32; cells_n + 1];
        for &k in &keys {
            start[k as usize + 1] += 1;
        }
        for c in 0..cells_n {
            start[c + 1] += start[c];
        }
        let mut at = start.clone();
        let mut order = vec![0u32; keys.len()];
        for (i, &k) in keys.iter().enumerate() {
            order[at[k as usize] as usize] = i as u32;
            at[k as usize] += 1;
        }
        let used: Vec<u16> = (0..cells_n).filter(|&c| start[c + 1] > start[c]).map(|c| c as u16).collect();
        let tile_of = |cell: u16| -> Option<Tile> {
            let tris = &order[start[cell as usize] as usize..start[cell as usize + 1] as usize];
            let mut ids: Vec<u32> = tris.iter().flat_map(|&t| indices[t as usize]).collect();
            ids.sort_unstable();
            ids.dedup();
            let verts: Vec<Vector> = ids.iter().map(|&i| vertices[i as usize]).collect();
            let idx: Vec<[u32; 3]> = tris.iter().map(|&t| indices[t as usize].map(|i| ids.binary_search(&i).expect("a vertex of the tile") as u32)).collect();
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for v in &verts {
                let p = v.to_array();
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            let items = runs(tris.iter().map(|&t| self.items[t as usize]));
            TriMesh::new(verts, idx).ok().map(|mesh| Tile { mesh, min: lo, max: hi, cell, items })
        };
        let made: Vec<Option<Tile>> = match jobs {
            Some(jobs) if used.len() > 1 => {
                let slots: Vec<std::sync::Mutex<Option<Tile>>> = used.iter().map(|_| std::sync::Mutex::new(None)).collect();
                jobs.par_for_at(wts_jobs::Priority::Streaming, "ground tiles", 0..used.len(), 1, |r| {
                    for i in r {
                        wts_trace::span!("ground tile");
                        *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = tile_of(used[i]);
                    }
                });
                slots.into_iter().map(|s| s.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
            }
            _ => used.iter().map(|&c| tile_of(c)).collect(),
        };
        let tiles: Vec<Tile> = made.into_iter().flatten().collect();
        let mut cells = vec![NO_TILE; cells_n];
        let mut pad = 0.0f32;
        for (n, t) in tiles.iter().enumerate() {
            cells[t.cell as usize] = n as u16;
            let (cx, cz) = (i32::from(t.cell) % GRID, i32::from(t.cell) / GRID);
            let (x0, z0) = ((cx - GRID_LOW) as f32 * TILE, (cz - GRID_LOW) as f32 * TILE);
            pad = pad.max(x0 - t.min[0]).max(t.max[0] - (x0 + TILE)).max(z0 - t.min[2]).max(t.max[2] - (z0 + TILE));
        }
        done(tiles, cells, pad)
    }
}

impl SectorCollision {
    /// Builds the ground of a package. `store` is the cooked-asset store the
    /// package's models are read from; without it only generated meshes are
    /// ground. It decodes every ground mesh, so it only runs on a job:
    /// [`CollisionWorld::submit`] is the way in.
    pub fn build(pkg: &SectorPackage, store: Option<&Store>) -> SectorCollision {
        Self::build_on(pkg, store, None)
    }

    /// [`Self::build`] with the meshes decoded and the tiles' trees built on
    /// `jobs` (streaming class), many at a time. The triangles come out in
    /// the same order as on one thread: each mesh's part is made on its own,
    /// then the parts are joined in the package's order.
    pub fn build_on(pkg: &SectorPackage, store: Option<&Store>, jobs: Option<&Jobs>) -> SectorCollision {
        Self::build_with(pkg, store, jobs, false)
    }

    /// The ground as one triangle tree on one thread, as it was built before
    /// the tiles. For checks: every ray must get the same answer from it.
    pub fn build_whole(pkg: &SectorPackage, store: Option<&Store>) -> SectorCollision {
        Self::build_with(pkg, store, None, true)
    }

    fn build_with(pkg: &SectorPackage, store: Option<&Store>, jobs: Option<&Jobs>, whole: bool) -> SectorCollision {
        wts_trace::span!("collision_build");
        let started = Instant::now();
        let ground_model: Vec<bool> = pkg.models.iter().map(|m| is_ground_model(m)).collect();
        // Draws sorted by mesh so each model is decoded once.
        // Curve models and buildings (Item) and what dresses a bridge (Decor) are no ground: the game's surface to drive on is
        // the road, the terrain and the prefab ground, and these are obstacles when they have a shape (`wts-world::collide`).
        // A water canal (`/model/railing/water_canal_curve.pmd`, no collision file) scaled 1.5 under the street at -102549,
        // 17355 has its bank crest 2.1 m over the street's 8.0 m; as ground it was a ledge across the lanes that stopped a
        // truck there (job 4 seed 1 and job 35 seed 1 in the Barstow matrix).
        let solid = |mesh: u32| pkg.generated_index(mesh).is_some_and(|i| matches!(pkg.mesh_classes.get(i), Some(wts_world::MeshClass::Item | wts_world::MeshClass::Decor)));
        let mut draws: Vec<&SectorDraw> = pkg.draws.iter().filter(|d| ground_model.get(d.mesh as usize).copied().unwrap_or(true) && !solid(d.mesh)).collect();
        draws.sort_by_key(|d| (d.mesh, d.submesh, d.instance));
        // One group per mesh.
        let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
        let mut at = 0;
        while at < draws.len() {
            let mesh = draws[at].mesh;
            let end = at + draws[at..].iter().take_while(|d| d.mesh == mesh).count();
            groups.push(at..end);
            at = end;
        }
        thread_local! {
            static TOOLS: std::cell::RefCell<Option<Decoder>> = std::cell::RefCell::new(Decoder::new().ok());
        }
        let part_of = |g: &std::ops::Range<usize>| {
            TOOLS.with(|t| {
                let decoder = &mut *t.borrow_mut();
                let group = &draws[g.clone()];
                let mesh = group[0].mesh;
                let mut part = Soup::default();
                if pkg.models.get(mesh as usize).is_some_and(|m| m.contains("/prefab/depots/")) {
                    part.roof_y = DEPOT_ROOF_Y;
                }
                let mut done = BTreeSet::new();
                let mut place = |vertices: &[Vertex], indices: &[u32], subs: &[Submesh]| {
                    for d in group {
                        // Terrain `invis.mat` ground is no wheel ground (open: RUN TERRAIN-INVIS-COLL, spec item-collision-and-curves
                        // 12.1.4): a strip of it 1.1 m over a carriageway held the wheels up (Barstow, -100940, 10456).
                        if d.mesh as usize >= pkg.models.len() && pkg.body_only_materials.binary_search(&d.material).is_ok() {
                            continue;
                        }
                        // The same submesh at the same instance can be drawn with
                        // several materials: once is enough here.
                        if !done.insert((d.mesh, d.submesh, d.instance)) {
                            continue;
                        }
                        if let (Some(sub), Some(inst)) = (subs.get(d.submesh as usize), pkg.instances.get(d.instance as usize)) {
                            part.add(vertices, indices, sub, inst.local, inst.basis, pkg.instance_items.get(d.instance as usize).copied().unwrap_or(0));
                        }
                    }
                };
                let mut shared = None;
                if (mesh as usize) < pkg.models.len() {
                    if let (Some(store), Some(dec)) = (store, decoder.as_mut())
                        && let Some(view) = store.mesh(&pkg.models[mesh as usize], dec).and_then(MeshView::new)
                    {
                        place(view.vertices(), view.indices(), view.submeshes());
                    }
                } else {
                    shared = with_generated_mesh(pkg, mesh, &mut place);
                }
                (part, shared)
            })
        };
        let mut soup = Soup::default();
        let (mut held, mut held_bytes) = (Vec::new(), 0usize);
        // A window at a time bounds what is held between the two passes.
        for window in groups.chunks(256) {
            let parts: Vec<(Soup, Option<Arc<CookedMesh>>)> = match jobs {
                Some(jobs) if window.len() > 1 => {
                    let slots: Vec<std::sync::Mutex<(Soup, Option<Arc<CookedMesh>>)>> = window.iter().map(|_| std::sync::Mutex::new((Soup::default(), None))).collect();
                    jobs.par_for_at(wts_jobs::Priority::Streaming, "ground meshes", 0..window.len(), 1, |r| {
                        for i in r {
                            // From the far end: the drawing job of the same sector decodes
                            // the same meshes from the near end, and each takes what the
                            // other has decoded.
                            let g = window.len() - 1 - i;
                            *slots[g].lock().unwrap_or_else(|e| e.into_inner()) = part_of(&window[g]);
                        }
                    });
                    slots.into_iter().map(|s| s.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
                }
                _ => window.iter().map(part_of).collect(),
            };
            for (part, shared) in parts {
                let base = soup.vertices.len() as u32;
                soup.vertices.extend(part.vertices);
                soup.indices.extend(part.indices.iter().map(|t| t.map(|i| i + base)));
                soup.items.extend(part.items);
                if let Some(m) = shared.filter(|_| held_bytes < HOLD_BYTES) {
                    held_bytes += std::mem::size_of_val(&m.vertices[..]) + std::mem::size_of_val(&m.indices[..]);
                    held.push(m);
                }
            }
        }
        drop(held);
        soup.finish(pkg.id, pkg.origin, started, jobs, whole)
    }

    /// A hash of the tiles' vertices and triangles: two builds with the same
    /// fingerprint give every ray the same answer.
    pub fn fingerprint(&self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        let mut eat = |v: u64| h = (h ^ v).wrapping_mul(0x100000001b3);
        for tile in &self.tiles {
            eat(u64::from(tile.cell));
            for v in tile.mesh.vertices() {
                [v.x, v.y, v.z].iter().for_each(|c| eat(u64::from(c.to_bits())));
            }
            for t in tile.mesh.indices() {
                t.iter().for_each(|&i| eat(u64::from(i)));
            }
            for &(first, item) in &tile.items {
                eat(u64::from(first));
                eat(item);
            }
        }
        eat(u64::from(self.triangles));
        h
    }

    /// How many triangle trees the sector's ground is in.
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// The box of the ground, sector-local (for tools).
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        (self.min, self.max)
    }

    /// Collision from plain triangles in sector-local coordinates (test pads).
    pub fn from_triangles(id: SectorId, origin: [f64; 3], vertices: &[[f32; 3]], indices: &[[u32; 3]]) -> SectorCollision {
        let soup = Soup { vertices: vertices.iter().map(|&v| Vector::from(v)).collect(), indices: indices.to_vec(), items: vec![0; indices.len()], roof_y: 0.0 };
        soup.finish(id, origin, Instant::now(), None, false)
    }

    /// Casts a ray given in world `f64`. `max` is the longest distance looked at.
    pub fn cast(&self, from: [f64; 3], dir: [f32; 3], max: f32) -> Option<Hit> {
        if self.tiles.is_empty() {
            return None;
        }
        let o = [0, 1, 2].map(|k| (from[k] - self.origin[k]) as f32);
        let end = [0, 1, 2].map(|k| o[k] + dir[k] * max);
        // The ray's box against the ground's box.
        for k in 0..3 {
            if o[k].max(end[k]) < self.min[k] || o[k].min(end[k]) > self.max[k] {
                return None;
            }
        }
        let d = Vector::from(dir);
        let ray = Ray::new(Vector::from(o), d);
        let mut best: Option<Hit> = None;
        let mut look = |t: &Tile| {
            for k in 0..3 {
                if o[k].max(end[k]) < t.min[k] || o[k].min(end[k]) > t.max[k] {
                    return;
                }
            }
            // The nearest of all tiles: a later tile only wins with a shorter distance.
            let reach = best.map_or(max, |b| b.distance);
            if let Some(hit) = t.mesh.cast_local_ray_and_get_normal(&ray, reach, false)
                && best.is_none_or(|b| hit.time_of_impact < b.distance)
            {
                let n = if hit.normal.dot(d) > 0.0 { -hit.normal } else { hit.normal };
                best = Some(Hit { distance: hit.time_of_impact, normal: n.to_array(), item: t.item(hit.subshape as u32) });
            }
        };
        if self.cells.is_empty() {
            self.tiles.iter().for_each(&mut look);
        } else {
            // The cells the ray's box touches, widened by how far a tile reaches out of its cell.
            let c = |v: f32| ((v / TILE).floor() as i32 + GRID_LOW).clamp(0, GRID - 1);
            let (x0, x1) = (c(o[0].min(end[0]) - self.pad), c(o[0].max(end[0]) + self.pad));
            let (z0, z1) = (c(o[2].min(end[2]) - self.pad), c(o[2].max(end[2]) + self.pad));
            for z in z0..=z1 {
                for x in x0..=x1 {
                    let t = self.cells[(z * GRID + x) as usize];
                    if t != NO_TILE {
                        look(&self.tiles[t as usize]);
                    }
                }
            }
        }
        best
    }
}

/// The sector a world position is in.
pub fn sector_of(x: f64, z: f64) -> SectorId {
    SectorId::new((x / SECTOR_SIZE).floor() as i32, (z / SECTOR_SIZE).floor() as i32)
}

/// The sectors a tick at `pos` needs, in a fixed order (those of the map only
/// when `known` is given).
fn needed(pos: [f64; 3], known: Option<&BTreeSet<SectorId>>) -> impl Iterator<Item = SectorId> + '_ {
    let lo = sector_of(pos[0] - REACH, pos[2] - REACH);
    let hi = sector_of(pos[0] + REACH, pos[2] + REACH);
    (lo.x..=hi.x).flat_map(move |x| (lo.z..=hi.z).map(move |z| SectorId::new(x, z))).filter(move |id| known.is_none_or(|k| k.contains(id)))
}

/// The collision a tick may look at: up to four sectors (`REACH` is far less
/// than a sector, so a position needs at most 2 by 2), and the `coll` floors of up to four obstacle
/// sectors ([`CollisionView::with_floors`]).
#[derive(Clone, Default)]
pub struct CollisionView {
    sectors: [Option<Arc<SectorCollision>>; 4],
    floors: [Option<Arc<wts_world::collide::SectorCollide>>; 4],
}

impl CollisionView {
    /// The nearest ground along a ray from a world position: the drawn ground, or a `coll` part's triangle
    /// that is not `invis` (spec item-collision-and-curves 10: stock wheels stand on those, from either side).
    pub fn cast(&self, from: [f64; 3], dir: [f32; 3], max: f32) -> Option<Hit> {
        let mut best: Option<Hit> = None;
        for s in self.sectors.iter().flatten() {
            if let Some(h) = s.cast(from, dir, best.map_or(max, |b| b.distance)) {
                if best.is_none_or(|b| h.distance < b.distance) {
                    best = Some(h);
                }
            }
        }
        for s in self.floors.iter().flatten() {
            if let Some((distance, normal, item)) = s.cast_ground(from, dir, best.map_or(max, |b| b.distance)) {
                if best.is_none_or(|b| distance < b.distance) {
                    best = Some(Hit { distance, normal, item });
                }
            }
        }
        best
    }

    /// This view with the `coll` floors of `obstacles` as ground too. No allocation.
    pub fn with_floors<'a>(&self, obstacles: impl IntoIterator<Item = &'a Arc<wts_world::collide::SectorCollide>>) -> CollisionView {
        let mut v = CollisionView { sectors: self.sectors.clone(), floors: Default::default() };
        for (slot, s) in v.floors.iter_mut().zip(obstacles) {
            *slot = Some(s.clone());
        }
        v
    }

    /// A view of fixed sectors (tests and tools).
    pub fn of(sectors: &[Arc<SectorCollision>]) -> CollisionView {
        let mut v = CollisionView::default();
        for (slot, s) in v.sectors.iter_mut().zip(sectors) {
            *slot = Some(s.clone());
        }
        v
    }
}

/// Loaded sector collision plus the builds in flight.
#[derive(Default)]
pub struct CollisionWorld {
    sectors: BTreeMap<SectorId, Arc<SectorCollision>>,
    pending: Vec<(SectorId, Handle<Option<SectorCollision>>)>,
    known: Option<BTreeSet<SectorId>>,
    failed: BTreeSet<SectorId>,
}

impl CollisionWorld {
    pub fn new() -> Self {
        Self::default()
    }

    /// Names the sectors the map has. Others are never waited for.
    pub fn set_known(&mut self, ids: impl IntoIterator<Item = SectorId>) {
        self.known = Some(ids.into_iter().collect());
    }

    /// Starts building a sector's collision on a job. `source` produces the
    /// package (from a loader's cache or a build); it runs on the job too.
    /// Does nothing when the sector is loaded or already being built.
    pub fn submit(&mut self, jobs: &Jobs, id: SectorId, store: Option<Arc<Store>>, source: impl FnOnce() -> Result<Arc<SectorPackage>> + Send + 'static) {
        if self.sectors.contains_key(&id) || self.pending.iter().any(|p| p.0 == id) || self.failed.contains(&id) {
            return;
        }
        // Streaming class: a build takes up to a second, and a job spawned from the frame thread
        // without a class is frame-critical (docs/threads.md).
        let pool = jobs.clone();
        let handle = jobs.spawn_in(wts_jobs::Priority::Streaming, move || match source() {
            Ok(pkg) => Some(SectorCollision::build_on(&pkg, store.as_deref(), Some(&pool))),
            Err(e) => {
                eprintln!("collision for sector {} {}: {e:#}", id.x, id.z);
                None
            }
        });
        self.pending.push((id, handle));
    }

    /// Swaps in every finished build. Never waits. Returns how many arrived.
    pub fn poll(&mut self) -> usize {
        let mut arrived = 0;
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].1.is_done() {
                let (id, handle) = self.pending.swap_remove(i);
                match handle.join() {
                    Some(c) => {
                        self.sectors.insert(id, Arc::new(c));
                    }
                    None => {
                        self.failed.insert(id);
                    }
                }
                arrived += 1;
            } else {
                i += 1;
            }
        }
        arrived
    }

    /// Takes over a build started elsewhere (the head start of a drive), as if
    /// [`Self::submit`] had started it. Ignored when the sector is here or on its way.
    pub fn adopt(&mut self, id: SectorId, handle: Handle<Option<SectorCollision>>) {
        if !(self.sectors.contains_key(&id) || self.pending.iter().any(|p| p.0 == id) || self.failed.contains(&id)) {
            self.pending.push((id, handle));
        }
    }

    /// Puts a built sector in directly.
    pub fn insert(&mut self, c: SectorCollision) {
        self.sectors.insert(c.id, Arc::new(c));
    }

    pub fn remove(&mut self, id: SectorId) {
        self.sectors.remove(&id);
    }

    pub fn get(&self, id: SectorId) -> Option<&Arc<SectorCollision>> {
        self.sectors.get(&id)
    }

    pub fn loaded(&self) -> impl Iterator<Item = SectorId> + '_ {
        self.sectors.keys().copied()
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Sectors a tick at `pos` needs.
    pub fn needed(&self, pos: [f64; 3]) -> impl Iterator<Item = SectorId> + '_ {
        needed(pos, self.known.as_ref())
    }

    /// Sectors a tick at `pos` needs and does not have (and has not failed).
    pub fn missing(&self, pos: [f64; 3]) -> impl Iterator<Item = SectorId> + '_ {
        self.needed(pos).filter(|id| !self.sectors.contains_key(id) && !self.failed.contains(id))
    }

    /// The collision for a tick at `pos`, or None while a needed sector is
    /// still loading (the simulation must wait, not tick).
    pub fn view(&self, pos: [f64; 3]) -> Option<CollisionView> {
        let mut v = CollisionView::default();
        for (slot, id) in self.needed(pos).enumerate() {
            match self.sectors.get(&id) {
                Some(s) => v.sectors[slot] = Some(s.clone()),
                None if self.failed.contains(&id) => {}
                None => return None,
            }
        }
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two squares side by side, 10 m apart in height: the left one road 7, the right one other ground.
    fn two_pads(whole: bool) -> SectorCollision {
        let mut s = Soup::default();
        for (x0, y, item) in [(100.0f32, 1.0f32, 7u64), (110.0, 11.0, 0)] {
            let base = s.vertices.len() as u32;
            for (x, z) in [(x0, 100.0), (x0 + 10.0, 100.0), (x0 + 10.0, 110.0), (x0, 110.0)] {
                s.vertices.push(Vector::new(x, y, z));
            }
            for t in [[0, 2, 1], [0, 3, 2]] {
                s.indices.push(t.map(|i| base + i));
                s.items.push(item);
            }
        }
        s.finish(SectorId::new(0, 0), [0.0; 3], Instant::now(), None, whole)
    }

    #[test]
    fn s15_1_a_ray_names_the_item_of_the_ground_it_hits() {
        for whole in [false, true] {
            let c = two_pads(whole);
            let down = [0.0, -1.0, 0.0];
            assert_eq!(c.cast([105.0, 3.0, 105.0], down, 4.0).map(|h| h.item), Some(7), "road pad");
            assert_eq!(c.cast([115.0, 13.0, 105.0], down, 4.0).map(|h| h.item), Some(0), "other ground");
            assert_eq!(c.cast([105.0, 6.0, 105.0], down, 4.0), None, "4.0 m ray ends 1 m above the pad");
        }
    }

    #[test]
    fn s15_1_item_runs() {
        let r = runs([5u64, 5, 0, 0, 9].into_iter());
        assert_eq!(&*r, &[(0, 5), (2, 0), (4, 9)]);
        let t = Tile { mesh: two_pads(true).tiles.into_iter().next().expect("a tile").mesh, min: [0.0; 3], max: [0.0; 3], cell: 0, items: r };
        assert_eq!([0, 1, 2, 3, 4].map(|i| t.item(i)), [5, 5, 0, 0, 9]);
    }
}
