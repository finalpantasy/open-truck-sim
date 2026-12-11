//! Turns the map items around a spot into what the renderer draws:
//! instances of cooked models (static models, prefabs) and meshes built at
//! load (road templates bent along their curves, terrain strips beside roads
//! and terrain items, bezier terrain patches).
//!
//! Behaviour follows what the public map docs say and what Roadwright's
//! renderer found matches the game in side-by-side pictures:
//! - a road look's `template_right` model is laid in copies along the road's
//!   Hermite curve (node tangents scaled by the chord length); a divided look
//!   also lays `template_left` turned half round; both sit `road_offset` off
//!   the centre line;
//! - a prefab is placed so its descriptor's origin node lands on the item's
//!   first map node, turned by the node's rotation;
//! - bezier patches are bicubic over 16 control points around their node.
//!
//! Not built yet (listed as M0 defects): terrain profiles and per-vertex quad
//! offsets (terrain strips are flat at road height), prefab corner terrain,
//! road-side vegetation scattering, sidewalks, Buildings and Curve items, signs.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use glam::{DQuat, DVec3, Quat, Vec3};
use wts_cook::cache::CookedModel;
use wts_cook::{Cache, CookedMesh, MeshInput, cook_mesh};
use wts_formats::defs::WorldDefs;
use wts_formats::map::files::DataPayload;
use wts_formats::map::kdop::node_position;
use wts_formats::map::{ItemData, Node};
use wts_formats::model::Model;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

use crate::road_look_parts::{is_collision_part, is_overlay_part};
use crate::road_parts::{copy_t, lateral, mirror_dir, part_width_factor, Slot};
use crate::bent::{BendParams, BentBuilder, CurveRec, KIND_TEMPLATE_LEFT, KIND_TEMPLATE_RIGHT, PieceMemo};
use crate::map::Loaded;
use crate::terrain::{self, Profile};

/// A placed object: 64-bit position, 32-bit rotation and scale.
#[derive(Debug, Clone, Copy)]
pub struct Instance {
    pub position: [f64; 3],
    /// Columns of rotation times scale.
    pub basis: [[f32; 3]; 3],
}

/// One submesh of one mesh, drawn at one instance with one material.
#[derive(Debug, Clone, Copy)]
pub struct Draw {
    pub mesh: u32,
    pub submesh: u32,
    pub instance: u32,
    pub material: u32,
}

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub items: BTreeMap<&'static str, usize>,
    pub models: usize,
    pub prefabs: usize,
    pub semaphores: usize,
    pub roads: usize,
    pub terrain_strips: usize,
    pub patches: usize,
    pub vegetation: usize,
    /// Buildings, Curve, Sign and FarModel items that produced geometry (see items.rs).
    pub drawn: BTreeMap<&'static str, usize>,
    pub missing: Vec<String>,
    /// Wall time of each build stage, milliseconds, in the order they ran.
    pub stage_ms: Vec<(&'static str, f32)>,
}

/// Stamps build stages.
pub(crate) struct StageClock(std::time::Instant);

impl StageClock {
    pub(crate) fn new() -> Self {
        StageClock(std::time::Instant::now())
    }
    /// Records the time since the last mark under `name`.
    pub(crate) fn mark(&mut self, out: &mut Vec<(&'static str, f32)>, name: &'static str) {
        out.push((name, self.0.elapsed().as_secs_f32() * 1000.0));
        self.0 = std::time::Instant::now();
    }
}

#[derive(Default)]
pub struct Scene {
    pub meshes: Vec<Arc<CookedMesh>>,
    /// Material names, indexed by `Draw::material`: a `.mat` path, plus a
    /// `#rrggbb` terrain colour on painted ground (`terrain::split_tint`).
    pub materials: Vec<String>,
    pub instances: Vec<Instance>,
    pub draws: Vec<Draw>,
    /// Meshes from this index on were generated from curves (roads, terrain,
    /// kerbs); the ones before are cooked models.
    pub first_generated_mesh: u32,
    /// What each generated mesh is (index `mesh - first_generated_mesh`), as the sector package stores it.
    pub generated_classes: Vec<MeshClass>,
    /// Uid of the road or prefab map item each instance belongs to (0: none), indexed like `instances`; `ots pick` prints it.
    pub instance_items: Vec<u64>,
    pub stats: Stats,
}

impl Scene {
    fn material(&mut self, ids: &mut HashMap<String, u32>, path: &str) -> u32 {
        if let Some(&i) = ids.get(path) {
            return i;
        }
        let i = self.materials.len() as u32;
        self.materials.push(path.to_string());
        ids.insert(path.to_string(), i);
        i
    }

    pub fn triangle_count(&self) -> usize {
        self.draws.iter().map(|d| self.meshes[d.mesh as usize].submeshes[d.submesh as usize].lods[0].index_count as usize / 3).sum()
    }
}

/// Where and what to build.
#[derive(Debug, Clone, Copy)]
pub struct Area {
    pub center: [f64; 3],
    /// Items whose anchor lies within this distance (ground plane) are built.
    pub radius: f64,
}

impl Area {
    pub(crate) fn holds(&self, p: [f64; 3]) -> bool {
        let (dx, dz) = (p[0] - self.center[0], p[2] - self.center[2]);
        dx * dx + dz * dz <= self.radius * self.radius
    }
}

/// What a build covers, and so which items it owns.
///
/// - `Circle`: the whole-area build. An item is built when its anchor node
///   (for curves: either end) lies in the circle.
/// - `Sector`: one 4,000 m grid square, `[x0, x0 + 4000) x [z0, z0 + 4000)`.
///   An item is owned by the one sector that holds its anchor node: the first
///   node of a road, terrain, building row or curve, the node of a model,
///   sign or patch, the first map node of a prefab. The owner builds the whole
///   item, also the part that reaches over the edge, and plants every plant
///   of its roads and terrain. The squares are half-open, so every item has
///   exactly one owner: nothing is cut at an edge (no seam) and nothing is
///   built twice (no duplicate).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Region {
    Circle(Area),
    Sector { x0: f64, z0: f64 },
}

impl From<Area> for Region {
    fn from(a: Area) -> Self {
        Region::Circle(a)
    }
}

impl Region {
    pub(crate) fn sector(x: i32, z: i32) -> Self {
        Region::Sector { x0: f64::from(x) * crate::map::SECTOR_SIZE, z0: f64::from(z) * crate::map::SECTOR_SIZE }
    }

    /// Whether an item anchored at `p` is built.
    pub(crate) fn holds(&self, p: [f64; 3]) -> bool {
        match self {
            Region::Circle(a) => a.holds(p),
            Region::Sector { x0, z0 } => {
                let s = crate::map::SECTOR_SIZE;
                p[0] >= *x0 && p[0] < x0 + s && p[2] >= *z0 && p[2] < z0 + s
            }
        }
    }

    /// Whether an item on a curve from `a` to `b` is built.
    pub(crate) fn holds_curve(&self, a: [f64; 3], b: [f64; 3]) -> bool {
        match self {
            Region::Circle(c) => c.holds(a) || c.holds(b),
            Region::Sector { .. } => self.holds(a),
        }
    }

    /// Whether a road from `a` to `b` that another sector builds comes close enough to this
    /// sector to press or uncover its ground: its ends' box, grown by the widest road plus
    /// `RoadIndex::REACH` and some room for the curve's bulge, meets the square.
    pub(crate) fn near_curve(&self, a: [f64; 3], b: [f64; 3]) -> bool {
        const ROOM: f64 = 96.0;
        match self {
            Region::Circle(_) => false,
            Region::Sector { x0, z0 } => {
                let s = crate::map::SECTOR_SIZE;
                a[0].max(b[0]) >= x0 - ROOM && a[0].min(b[0]) < x0 + s + ROOM && a[2].max(b[2]) >= z0 - ROOM && a[2].min(b[2]) < z0 + s + ROOM
            }
        }
    }

    /// The circle that also cuts single plants, if this is one.
    pub(crate) fn circle(&self) -> Option<&Area> {
        match self {
            Region::Circle(a) => Some(a),
            Region::Sector { .. } => None,
        }
    }
}

/// Ground texture coordinates: one repeat per 8 m of world, counted from the
/// corner of the 4,000 m sector the mesh anchor is in. 4,000 m is a whole
/// number of repeats, so the pattern runs on across meshes and sectors, and
/// the values stay small (no absolute world position goes to `f32`).
pub(crate) fn ground_uv(anchor: DVec3, w: DVec3) -> [f32; 2] {
    let s = crate::map::SECTOR_SIZE;
    [((w.x - (anchor.x / s).floor() * s) / 8.0) as f32, ((w.z - (anchor.z / s).floor() * s) / 8.0) as f32]
}

pub(crate) fn dpos(n: &Node) -> DVec3 {
    DVec3::from(node_position(n))
}

/// A node rotation (scalar first) as a unit quaternion. A rotation that is all
/// zero or not a number counts as not turned: normalizing it gives NaN, and a
/// NaN model is an obstacle the truck stops against with nothing to see
/// (stock ETS2: a plane tree in Berlin, and one more thing on a Roma ramp).
pub(crate) fn dquat(q: [f32; 4]) -> DQuat {
    let q = DQuat::from_xyzw(f64::from(q[1]), f64::from(q[2]), f64::from(q[3]), f64::from(q[0]));
    if q.is_finite() && q.length_squared() > 1e-12 {
        q.normalize()
    } else {
        DQuat::IDENTITY
    }
}

pub(crate) fn basis(rot: Quat, scale: Vec3) -> [[f32; 3]; 3] {
    // A scale or turn that is not a number (stock ETS2 has such model items) counts as none.
    let (rot, scale) = (if rot.is_finite() { rot } else { Quat::IDENTITY }, if scale.is_finite() { scale } else { Vec3::ONE });
    let m =glam::Mat3::from_quat(rot) * glam::Mat3::from_diagonal(scale);
    [m.x_axis.to_array(), m.y_axis.to_array(), m.z_axis.to_array()]
}

const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Hermite point and tangent between two nodes (tangents are the node
/// directions scaled by the chord length).
pub fn hermite(a: &Node, b: &Node, t: f64) -> (DVec3, DVec3) {
    CurveRec::from_nodes(a, b).at(t)
}

/// Triangles of one material, positions relative to the mesh anchor.
#[derive(Default)]
pub(crate) struct Batch {
    pub(crate) pos: Vec<[f32; 3]>,
    pub(crate) nrm: Vec<[f32; 3]>,
    pub(crate) uv: Vec<[f32; 2]>,
    /// Vertex colour (RGBA bytes), per vertex, or empty (detail plants only).
    pub(crate) col: Vec<[u8; 4]>,
    pub(crate) idx: Vec<u32>,
}

impl Batch {
    fn grid(&mut self, cols: usize, rows: usize, verts: impl IntoIterator<Item = ([f32; 3], [f32; 3], [f32; 2])>) {
        let base = self.pos.len() as u32;
        for (p, n, t) in verts {
            self.pos.push(p);
            self.nrm.push(n);
            self.uv.push(t);
        }
        let w = (cols + 1) as u32;
        for r in 0..rows {
            for c in 0..cols {
                let i = base + (r * (cols + 1) + c) as u32;
                self.idx.extend_from_slice(&[i, i + w, i + 1, i + 1, i + w, i + w + 1]);
            }
        }
    }
}

/// What a generated mesh is, for size reports and for picking its stored form.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MeshClass {
    /// A road template bent along its curve.
    Road = 0,
    /// A terrain strip beside a road or a terrain item.
    Terrain = 1,
    /// A bezier terrain patch.
    Patch = 2,
    /// Buildings, curve models, signs (see items.rs).
    #[default]
    Item = 3,
    /// Sidewalks, kerbs, shoulders, prefab corner ground.
    Sidewalk = 4,
    /// Curve models that only dress a bridge and hold no obstacle of their own (bridge bottoms, see items.rs).
    Decor = 5,
}

impl MeshClass {
    pub const ALL: [MeshClass; 6] = [MeshClass::Road, MeshClass::Terrain, MeshClass::Patch, MeshClass::Item, MeshClass::Sidewalk, MeshClass::Decor];

    pub fn from_u8(v: u8) -> Self {
        Self::ALL.get(v as usize).copied().unwrap_or_default()
    }
}

/// A mesh built at load: an anchor and per-material batches.
pub(crate) struct Built {
    pub(crate) class: MeshClass,
    pub(crate) anchor: DVec3,
    pub(crate) batches: BTreeMap<String, Batch>,
    /// Models bent along curves, kept as a recipe (see `bent.rs`). A mesh
    /// has batches or a recipe, not both.
    pub(crate) bent: BentBuilder,
    /// Uid of the road or prefab map item this mesh is ground of (gps-complete.md 15.1: the item the truck stands on),
    /// 0 for anything else.
    pub(crate) item: u64,
}

impl Built {
    pub(crate) fn new(class: MeshClass, anchor: DVec3) -> Self {
        Built { class, anchor, batches: BTreeMap::new(), bent: BentBuilder::default(), item: 0 }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.batches.is_empty() && self.bent.is_empty()
    }

    /// The mesh as the renderer draws it, and its material names in submesh
    /// order. A recipe is expanded (used by the whole-area build; a sector
    /// package keeps the recipe).
    pub(crate) fn cook(&self) -> (CookedMesh, Vec<String>) {
        if !self.bent.is_empty() {
            let (mesh, names) = self.bent.finish(self.anchor, &mut |p| self.bent.pieces.iter().position(|q| Arc::ptr_eq(p, q)).expect("own piece") as u32);
            let mut out = CookedMesh::default();
            mesh.expand(&self.bent.pieces, &mut out);
            return (out, names);
        }
        let inputs: Vec<MeshInput<'_>> = self.batches.values().enumerate().map(|(i, x)| MeshInput { material: i as u32, part: 0, positions: &x.pos, normals: &x.nrm, uvs: &x.uv, indices: &x.idx }).collect();
        let extras: Vec<wts_cook::mesh::PieceExtra<'_>> = self.batches.values().map(|x| wts_cook::mesh::PieceExtra { colors: &x.col, ..Default::default() }).collect();
        let mesh = if extras.iter().any(|e| !e.colors.is_empty()) { wts_cook::mesh::cook_mesh_ex(&inputs, &extras) } else { cook_mesh(&inputs) };
        (mesh, self.batches.keys().cloned().collect())
    }
}

/// The local frame along a road at `t`: point, right, up, forward. Right carries the nodes' roll (spec
/// road-node-roll: every lateral placement is centre plus distance along the rolled right axis); up is the
/// unrolled one, so heights added along it stay vertical.
pub(crate) fn frame(a: &Node, b: &Node, t: f64) -> (DVec3, DVec3, DVec3, DVec3) {
    CurveRec::from_nodes(a, b).with_node_roll(a, b).frame_road(t)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Right,
    Left,
}

/// How far generated ground sits below its computed height, metres. Roads and
/// prefab road surfaces lie at exactly the height of ground that other items
/// spread under them (a side road's 80 m dirt strip under a highway on I-15
/// east of Barstow), and the game shows the road there. Our own rule: every
/// ground vertex except a strip's inner row is lowered by this much, so the
/// road wins the depth test and the strip still meets its own road's edge.
pub(crate) const GROUND_DROP: f64 = 0.03;

/// Road centre line samples on a 32 m grid, for [`RoadIndex::press`].
#[derive(Default)]
pub(crate) struct RoadIndex {
    /// Cell -> (x, z, surface height, half width) of each sample in it.
    cells: HashMap<(i32, i32), Vec<[f64; 4]>>,
    /// Same samples with the number of the road they belong to, for [`RoadIndex::uncover`].
    owners: HashMap<(i32, i32), Vec<([f64; 4], usize)>>,
    /// Centre-line samples with the road's direction and its reach to the right and left: x, z,
    /// height, direction x and z, reach right, reach left.
    sides: HashMap<(i32, i32), Vec<[f64; 7]>>,
}

impl RoadIndex {
    const CELL: f64 = 32.0;
    /// Ground this far past a road's edge is still pressed: a ground triangle
    /// that crosses the road has a corner within this distance.
    const REACH: f64 = 24.0;
    /// Ground higher than this above the road is a bank or a cliff and stays.
    const BAND: f64 = 1.5;
    /// Ground over a carriageway and lower than this above it is a lid (see [`RoadIndex::uncover`]):
    /// a truck is 4 m tall, so nothing drivable passes under it.
    const LID: f64 = 4.5;

    /// Adds a road's centre line, sampled about every 4 m.
    pub(crate) fn add(&mut self, a: &Node, b: &Node, length: f64, half: f64, road: usize) {
        let n = (length / 4.0).ceil().max(1.0) as usize;
        for i in 0..=n {
            let (p, _) = hermite(a, b, i as f64 / n as f64);
            let cell = ((p.x / Self::CELL).floor() as i32, (p.z / Self::CELL).floor() as i32);
            self.cells.entry(cell).or_default().push([p.x, p.z, p.y, half]);
            self.owners.entry(cell).or_default().push(([p.x, p.z, p.y, half], road));
        }
    }

    /// Height to press a ground point at `w` down to, when it lies beside or
    /// on a road and up to [`BAND`](Self::BAND) above that road's surface.
    fn limit(&self, w: DVec3) -> Option<f64> {
        let (cx, cz) = ((w.x / Self::CELL).floor() as i32, (w.z / Self::CELL).floor() as i32);
        let mut best: Option<f64> = None;
        for dx in -2..=2 {
            for dz in -2..=2 {
                let Some(v) = self.cells.get(&(cx + dx, cz + dz)) else { continue };
                for s in v {
                    let d2 = (s[0] - w.x).powi(2) + (s[1] - w.z).powi(2);
                    let reach = s[3] + Self::REACH;
                    let top = s[2] - GROUND_DROP;
                    if d2 < reach * reach && w.y > top && w.y < top + Self::BAND {
                        best = Some(best.map_or(top, |b| b.min(top)));
                    }
                }
            }
        }
        best
    }

    /// Whether `w` lies on a road surface (within its half width, within 1 m of its height).
    pub(crate) fn on_road(&self, w: DVec3) -> bool {
        let (cx, cz) = ((w.x / Self::CELL).floor() as i32, (w.z / Self::CELL).floor() as i32);
        (-1..=1).any(|dx| {
            (-1..=1).any(|dz| {
                self.cells.get(&(cx + dx, cz + dz)).is_some_and(|v| v.iter().any(|s| (s[0] - w.x).powi(2) + (s[1] - w.z).powi(2) < (s[3] + 0.3).powi(2) && (s[2] - w.y).abs() < 1.0))
            })
        })
    }

    /// Takes away ground that lies as a lid over another road: every triangle
    /// with a point over a carriageway (inside its half width) and between
    /// [`BAND`](Self::BAND) and [`LID`](Self::LID) above its surface. `own` is the road the
    /// ground belongs to (`usize::MAX` for terrain items and patches); its own
    /// banks stay. Our own rule, not a game rule: at Berlin (9716, -9800) a
    /// side road's 80 m wide flat ground at 41.4 m covers an underpass ramp that
    /// drops from 41.4 to 35.1 m, the truck rode up onto it and fell off the
    /// far end. Nothing public says how the game keeps that ground off the
    /// ramp. Ground more than 4.5 m above a road is left: it may be a tunnel's hill.
    pub(crate) fn uncover(&self, mesh: &mut Built, own: usize) {
        if self.owners.is_empty() {
            return;
        }
        let anchor = mesh.anchor;
        let lid = |w: DVec3| {
            let (cx, cz) = ((w.x / Self::CELL).floor() as i32, (w.z / Self::CELL).floor() as i32);
            (-1..=1).any(|dx| {
                (-1..=1).any(|dz| {
                    self.owners.get(&(cx + dx, cz + dz)).is_some_and(|v| v.iter().any(|(s, road)| *road != own && (s[0] - w.x).powi(2) + (s[1] - w.z).powi(2) < s[3] * s[3] && w.y > s[2] + Self::BAND && w.y < s[2] + Self::LID))
                })
            })
        };
        for b in mesh.batches.values_mut() {
            let at = |i: u32| anchor + DVec3::from(b.pos[i as usize].map(f64::from));
            let mut kept = Vec::with_capacity(b.idx.len());
            for t in b.idx.chunks_exact(3) {
                let (p, q, r) = (at(t[0]), at(t[1]), at(t[2]));
                if ![p, q, r, (p + q) * 0.5, (q + r) * 0.5, (r + p) * 0.5, (p + q + r) / 3.0].into_iter().any(lid) {
                    kept.extend_from_slice(t);
                }
            }
            b.idx = kept;
        }
    }

    /// Presses the ground of a terrain item or patch under nearby roads. Our
    /// own rule, not a game rule: stock shows the road where our build of a
    /// terrain item's far columns comes out a few decimetres above it (the
    /// rest area on CA-190 at -95630, 3833), and what makes the stock ground
    /// lower there is not known. Ground more than 1.5 m above the road stays.
    ///
    /// Only the corners of triangles that reach over a carriageway are pressed (2026-12-06). Before,
    /// every vertex within 24 m of a road went down to the lowest road height in reach, which put
    /// a verge 0.4 m below the road's own strip and the junction's corner ground on a sloping road
    /// (Barstow, -95830, 12531) and showed the sky through the step.
    pub(crate) fn press(&self, mesh: &mut Built) {
        if self.cells.is_empty() {
            return;
        }
        let anchor = mesh.anchor;
        let key = |p: &[f32; 3]| [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()];
        // Positions of corners of triangles that cross a road, by their exact stored value, so
        // every copy of a shared corner moves and the mesh stays closed.
        let mut pressed: HashSet<[u32; 3]> = HashSet::new();
        for b in mesh.batches.values() {
            let at = |i: u32| anchor + DVec3::from(b.pos[i as usize].map(f64::from));
            for t in b.idx.chunks_exact(3) {
                let (p, q, r) = (at(t[0]), at(t[1]), at(t[2]));
                let longest = p.distance(q).max(q.distance(r)).max(r.distance(p));
                if ![p, q, r].into_iter().any(|w| self.near(w, longest)) {
                    continue;
                }
                // Points about every 3 m across the triangle.
                let n = ((longest / 3.0).ceil() as usize).clamp(2, 24);
                let over = (0..=n).any(|i| {
                    (0..=n - i).any(|j| {
                        let (u, v) = (i as f64 / n as f64, j as f64 / n as f64);
                        self.over(p * (1.0 - u - v) + q * u + r * v)
                    })
                });
                if over {
                    pressed.extend(t.iter().map(|i| key(&b.pos[*i as usize])));
                }
            }
        }
        if pressed.is_empty() {
            return;
        }
        for b in mesh.batches.values_mut() {
            for p in &mut b.pos {
                if !pressed.contains(&key(p)) {
                    continue;
                }
                let w = anchor + DVec3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
                if let Some(y) = self.limit(w) {
                    p[1] = (y - anchor.y) as f32;
                }
            }
        }
    }

    /// Whether a road sample lies within `r` metres of `w` past the road's edge.
    fn near(&self, w: DVec3, r: f64) -> bool {
        let (cx, cz) = ((w.x / Self::CELL).floor() as i32, (w.z / Self::CELL).floor() as i32);
        let span = ((r + 16.0) / Self::CELL).ceil() as i32;
        (-span..=span).any(|dx| (-span..=span).any(|dz| self.cells.get(&(cx + dx, cz + dz)).is_some_and(|v| v.iter().any(|s| (s[0] - w.x).powi(2) + (s[1] - w.z).powi(2) < (s[3] + r).powi(2)))))
    }

    /// Whether `w` lies over a carriageway, above its surface and up to [`BAND`](Self::BAND) above it.
    fn over(&self, w: DVec3) -> bool {
        let (cx, cz) = ((w.x / Self::CELL).floor() as i32, (w.z / Self::CELL).floor() as i32);
        (-1..=1).any(|dx| {
            (-1..=1).any(|dz| {
                self.sides.get(&(cx + dx, cz + dz)).is_some_and(|v| {
                    v.iter().any(|s| {
                        let top = s[2] - GROUND_DROP;
                        let (ox, oz) = (w.x - s[0], w.z - s[1]);
                        // Along the road within half a sample step; across it within the reach of that side.
                        let (along, across) = (ox * s[3] + oz * s[4], oz * s[3] - ox * s[4]);
                        along.abs() < 2.5 && across < s[5] && -across < s[6] && w.y > top && w.y < top + Self::BAND
                    })
                })
            })
        })
    }

    /// Adds a road's centre line with how far its surface reaches to the right and to the left
    /// (an asymmetric template reaches 10 m one way and 6 m the other), for [`RoadIndex::press`].
    pub(crate) fn add_sides(&mut self, a: &Node, b: &Node, length: f64, reach: [f64; 2]) {
        let n = (length / 4.0).ceil().max(1.0) as usize;
        for i in 0..=n {
            let (p, d) = hermite(a, b, i as f64 / n as f64);
            let f = DVec3::new(d.x, 0.0, d.z).normalize_or_zero();
            let cell = ((p.x / Self::CELL).floor() as i32, (p.z / Self::CELL).floor() as i32);
            self.sides.entry(cell).or_default().push([p.x, p.z, p.y, f.x, f.z, reach[0], reach[1]]);
        }
    }
}

/// The ground stand-in pieces of road templates and road edges. Their material
/// samples `ter_trans_placeholder.tobj` (a flat green texture); the game draws
/// them with the ground next to the road. Source: the texture's name and the
/// stock pictures of the parity set, where the strips show the verge's ground.
#[derive(Clone, Copy)]
pub(crate) struct StandIn<'a> {
    /// Tells a stand-in material from its `.mat` path.
    pub(crate) is: &'a (dyn Fn(&str) -> bool + Sync),
    /// The ground material to draw stand-in pieces with; `None` leaves them as they are.
    pub(crate) ground: Option<&'a str>,
    /// Bend only the stand-in pieces (the rest is kept as a recipe elsewhere).
    pub(crate) only: bool,
}

impl<'a> StandIn<'a> {
    fn ground_for(&self, mat: &str) -> Option<&'a str> {
        self.ground.filter(|_| (self.is)(mat))
    }
}

/// True when the material at `mat` samples the ground stand-in texture. Read
/// once per material path and remembered for the run.
/// Whether the material's effect draws a second layer from vertex colour or
/// UV sets 1 and 2, so a mesh built at load keeps those streams for it. The
/// same names as the renderer's `scene::effect_kind` (docs/materials.md section 4;
/// SCS Blender Tools `eut2/*/__init__.py`, SCS modding wiki "Supported shaders").
/// A one-layer effect also scales its colour by the vertex colour; that is left
/// out here: it costs 24 bytes a vertex on every fence and rail.
pub(crate) fn is_layered(vfs: &Vfs, mat: &str) -> bool {
    layer_streams(vfs, mat) != 0
}

/// What a material reads besides UV set 0 and the vertex colour: 0 nothing, 1 UV set 1
/// (every layered effect, and `billboard`), 2 also UV set 2 (only `.iamod.`, whose mask layer uses it; the
/// renderer's `draw.frag` reads set 2 nowhere else).
pub(crate) fn layer_streams(vfs: &Vfs, mat: &str) -> u8 {
    static MEMO: std::sync::OnceLock<std::sync::Mutex<HashMap<String, u8>>> = std::sync::OnceLock::new();
    let memo = MEMO.get_or_init(Default::default);
    if let Some(v) = memo.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(mat) {
        return *v;
    }
    let path = mat.split('#').next().unwrap_or(mat);
    let v = wts_formats::material::Material::load(vfs, path).map_or(0, |m| {
        let e = m.effect.as_str();
        let layered = !e.contains(".tg1") && [".amod.", ".iamod.", ".mult.dif", ".weight.dif", ".over.dif.opac", ".oclu"].iter().any(|k| e.contains(k));
        // `eut2.billboard` quads have no width in the file; the shader widens them from UV set 1.
        u8::from(layered || e.contains(".billboard")) + u8::from(layered && e.contains(".iamod."))
    });
    memo.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(mat.to_string(), v);
    v
}

pub(crate) fn is_stand_in(vfs: &Vfs, mat: &str) -> bool {
    static MEMO: std::sync::OnceLock<std::sync::Mutex<HashMap<String, bool>>> = std::sync::OnceLock::new();
    let memo = MEMO.get_or_init(Default::default);
    if let Some(v) = memo.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(mat) {
        return *v;
    }
    const NAME: &[u8] = b"ter_trans_placeholder";
    let v = vfs.read(mat).is_ok_and(|b| b.windows(NAME.len()).any(|w| w == NAME));
    memo.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(mat.to_string(), v);
    v
}

/// The ground material along the inner edge of a painted side: the key most
/// cells of the grid's first column carry (`None` without materials).
pub(crate) fn inner_ground(defs: &WorldDefs, q: &wts_formats::map::common::QuadInfo) -> Option<String> {
    let mats: Vec<String> = terrain_mats(defs, &q.materials);
    let mats = terrain::keyed(&mats, &q.colors);
    let (qx, qy) = (usize::from(q.size_x), usize::from(q.size_y));
    let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
    if qx > 0 && qy > 0 && q.quads.len() >= qx * qy {
        // A grid holds one value per vertex (rows of `qx + 1`) or one per cell (rows of `qx`), as
        // `terrain::grid_cells` reads it; with the cell stride on a vertex grid row r read column qx + 1 - r of row r - 1.
        let stride = if q.quads.len() >= (qx + 1) * (qy + 1) { qx + 1 } else { qx };
        for r in 0..qy {
            *counts.entry(terrain::vertex_key(q.quads[r * stride])).or_default() += 1;
        }
    }
    let key = counts.into_iter().max_by_key(|&(k, n)| (n, std::cmp::Reverse(k))).map_or(0, |(k, _)| k);
    mats.get(key).or(mats.first()).cloned()
}

/// A road template copy is laid on the template's nominal 15 m (z 0 to -15), not on the box of the
/// parts shown: every stock template spans exactly that, only `us_2_freeway`'s optional parts stick
/// out (to 15.27 m). Neighbouring copies then share end vertices, so a decal strip is drawn once at
/// a join; parts past the edge clamp onto it. Source: our spec `road-template-joins`.
// roads-complete R3.1: the copy unit is this fixed 15 m times `template_repeat`, not the model box.
pub(crate) const COPY_LENGTH: f32 = 15.0;

/// Copies on a road piece of `length` metres: `max(1, ceil(length x 1/15 in f32) div repeat)` (spec road-template-joins correction 2026-12-10; `unit` = 15 m x `template_repeat`).
pub(crate) fn copy_count(length: f64, unit: f32) -> usize {
    crate::road_rules::template_copies(length as f32, (unit / COPY_LENGTH).round().max(1.0) as u32) as usize
}


/// One placement pass of a road side: the copies it covers and the variant it draws them with.
pub(crate) struct Pass {
    only: Option<(u32, u32)>,
    skip: Vec<(u32, u32)>,
}

impl Pass {
    pub(crate) fn as_sel(&self) -> CopySel<'_> {
        CopySel { only: self.only, skip: &self.skip }
    }
}

/// Roads-complete R4.4, R5.7: the passes of one side's template: the base pass (copies no override covers, the
/// item's variant) then one pass per accepted variant override, in list order, each with its own variant.
/// `list` is the item's `(position, count, variant)` entries. With a hand-over (`handover`, R1.6) a position-0 entry is dropped
pub(crate) fn variant_passes(list: &[(i16, u16, u64)], copies: u32, base_variant: u64, handover: bool) -> Vec<(Pass, u64)> {
    use crate::road_parts::{accept_overrides_indexed, Over};
    let over: Vec<Over> = list.iter().map(|e| Over { position: i32::from(e.0), count: i32::from(e.1) }).collect();
    let accepted = accept_overrides_indexed(&over, copies, true, handover);
    let mut skip: Vec<(u32, u32)> = accepted.iter().map(|&(_, a, b)| (a, b)).collect();
    // Hand-over parts are placed on copy 0 only (R1.6), so the base pass leaves copy 0 to them.
    if handover {
        skip.push((0, 1));
    }
    let mut passes = vec![(Pass { only: None, skip }, base_variant)];
    passes.extend(accepted.into_iter().filter(|&(_, a, b)| b > a).map(|(i, a, b)| (Pass { only: Some((a, b)), skip: Vec::new() }, list[i].2)));
    passes
}

/// Roads-complete R1.6, R4.4: the hand-over pass of a side: copy 0 only, drawn in the neighbour's model look.
pub(crate) fn handover_pass() -> Pass {
    Pass { only: Some((0, 1)), skip: Vec::new() }
}
/// Roads-complete R4.4, R5.6: the passes of one edge part: the base pass (copies no accepted edge override covers) then one
/// pass per accepted override, in list order, tagged with the list entry it came from. `list` is `(position, count)`.
pub(crate) fn edge_passes(list: &[(i16, u16)], copies: u32) -> Vec<(Pass, Option<usize>)> {
    use crate::road_parts::{accept_overrides_indexed, Over};
    let over: Vec<Over> = list.iter().map(|e| Over { position: i32::from(e.0), count: i32::from(e.1) }).collect();
    let accepted = accept_overrides_indexed(&over, copies, false, false);
    let skip: Vec<(u32, u32)> = accepted.iter().map(|&(_, a, b)| (a, b)).collect();
    let mut passes = vec![(Pass { only: None, skip }, None)];
    passes.extend(accepted.into_iter().filter(|&(_, a, b)| b > a).map(|(i, a, b)| (Pass { only: Some((a, b)), skip: Vec::new() }, Some(i))));
    passes
}

/// Roads-complete R5.1-R5.3 (`road_look_parts::drawn_parts`): the model's part indices drawn for one side and variant: the
/// variant's visible parts plus the item's own add list, never a collision part, no add-list overlay part.
/// R5.4 (RQ-1211-RD1 open: does the overlay exclusion also cover parts the variant table shows?): current behavior kept, so a
/// part the variant table shows is drawn even when it is an overlay part; only the add list is held back (O4 stub, none drawn).
pub(crate) fn drawn_part_set(template: &Model, variant: usize, add: &[u64]) -> Vec<bool> {
    use crate::road_look_parts::drawn_parts;
    let names: Vec<String> = template.part_names.iter().map(|t| wts_formats::token_text(*t)).collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let add_names: Vec<String> = add.iter().map(|t| wts_formats::token_text(*t)).collect();
    let add_refs: Vec<&str> = add_names.iter().map(String::as_str).collect();
    let visible: Vec<bool> = (0..names.len()).map(|p| template.shows(variant, p)).collect();
    let mut set = vec![false; names.len()];
    for p in drawn_parts(&visible, &name_refs, &add_refs) {
        set[p] = true;
    }
    for (p, n) in names.iter().enumerate() {
        if visible[p] && is_overlay_part(n) && !is_collision_part(n) {
            set[p] = true;
        }
    }
    set
}

/// Bends a road template along a road (see the module doc).
#[allow(clippy::too_many_arguments)]
// roads-complete R3.4: the bending is done once on the CPU when the item builds.
pub(crate) fn bend_template(a: &Node, b: &Node, length: f64, template: &Model, look: u64, variant: u64, add: &[u64], side: Side, offset: f32, stand_in: StandIn<'_>, unit: f32, out: &mut Built) {
    bend_template_sel(a, b, length, template, look, variant, add, side, offset, stand_in, unit, CopySel::ALL, out);
}

/// Which copies of a template one pass places (roads-complete R4.4): the base pass skips the copies an accepted
/// override covers; an override pass places only its own range.
#[derive(Clone, Copy)]
pub(crate) struct CopySel<'a> {
    pub(crate) only: Option<(u32, u32)>,
    pub(crate) skip: &'a [(u32, u32)],
}

impl CopySel<'_> {
    pub(crate) const ALL: CopySel<'static> = CopySel { only: None, skip: &[] };

    pub(crate) fn has(&self, k: u32) -> bool {
        self.only.is_none_or(|(a, b)| k >= a && k < b) && crate::road_parts::base_places(k, self.skip, false)
    }
}

/// [`bend_template`] over the copies `sel` picks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bend_template_sel(a: &Node, b: &Node, length: f64, template: &Model, look: u64, variant: u64, add: &[u64], side: Side, offset: f32, stand_in: StandIn<'_>, unit: f32, sel: CopySel<'_>, out: &mut Built) {
    let look = template.look_index(look);
    let variant = template.variant_index(variant);
    let Some(mats) = template.desc.materials.get(look) else { return };
    let drawn = drawn_part_set(template, variant, add);
    let shown: Vec<&wts_formats::model::Piece> = template.pieces.iter().filter(|p| drawn[p.part]).collect();
    if shown.iter().all(|p| p.positions.is_empty()) {
        return;
    }
    let copies = copy_count(length, unit);
    // Slot of the part (roads-complete R4.7): its side and mirror factors give the lateral term and the normal flip.
    let slot = if side == Side::Left { Slot::LeftTemplate } else { Slot::RightTemplate };
    for piece in shown {
        let Some(mat) = mats.get(piece.material) else { continue };
        let ground = stand_in.ground_for(mat);
        if stand_in.only && ground.is_none() {
            continue;
        }
        let batch = out.batches.entry(ground.map_or_else(|| mat.clone(), str::to_string)).or_default();
        for k in (0..copies).filter(|k| sel.has(*k as u32)) {
            let base = batch.pos.len() as u32;
            for (i, v) in piece.positions.iter().enumerate() {
                let n = piece.normals[i];
                // R3.2 (clamped along, O3 interim) and R4.7 (a mirrored part runs backward); R4.3 lateral and normal flip.
                let t = copy_t(k as u32, copies as u32, f64::from(v[2]), f64::from(unit), slot.mirror() < 0.0);
                let x = lateral(f64::from(v[0]), slot, part_width_factor(slot, false, 0.0, 0.0, t), f64::from(offset), 0.0);
                let [nx, _, nz] = mirror_dir([f64::from(n[0]), 0.0, f64::from(n[2])], slot);
                let (p, right, up, fwd) = frame(a, b, t);
                let world = p + right * x + up * f64::from(v[1]);
                let nn = right * nx + up * f64::from(n[1]) - fwd * nz;
                batch.pos.push((world - out.anchor).as_vec3().to_array());
                batch.nrm.push(nn.as_vec3().to_array());
                batch.uv.push(if ground.is_some() { ground_uv(out.anchor, world) } else { piece.uvs[i] });
            }
            batch.idx.extend(piece.indices.iter().map(|i| base + i));
        }
    }
}

/// [`bend_template`] as a recipe: the same copies of the same pieces, kept as
/// segments in `out.bent` instead of as vertices.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bend_template_recipe(a: &Node, b: &Node, length: f64, template: &Model, look: u64, variant: u64, add: &[u64], side: Side, offset: f32, stand_in: StandIn<'_>, unit: f32, memo: &PieceMemo, out: &mut Built) {
    bend_template_recipe_sel(a, b, length, template, look, variant, add, side, offset, stand_in, unit, memo, CopySel::ALL, out);
}

/// [`bend_template_recipe`] over the copies `sel` picks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bend_template_recipe_sel(a: &Node, b: &Node, length: f64, template: &Model, look: u64, variant: u64, add: &[u64], side: Side, offset: f32, stand_in: StandIn<'_>, unit: f32, memo: &PieceMemo, sel: CopySel<'_>, out: &mut Built) {
    let look = template.look_index(look);
    let variant = template.variant_index(variant);
    let Some(mats) = template.desc.materials.get(look) else { return };
    let drawn = drawn_part_set(template, variant, add);
    let shown: Vec<usize> = (0..template.pieces.len()).filter(|i| drawn[template.pieces[*i].part]).collect();
    if shown.iter().all(|i| template.pieces[*i].positions.is_empty()) {
        return;
    }
    let (z_hi, span, copies) = (0.0_f32, unit, copy_count(length, unit));
    let params = out.bent.add_params(BendParams {
        kind: if side == Side::Left { KIND_TEMPLATE_LEFT } else { KIND_TEMPLATE_RIGHT },
        copies: copies as u32,
        z_hi,
        div: span,
        offset,
        curve: CurveRec::from_nodes(a, b).with_node_roll(a, b),
        ..Default::default()
    });
    for i in shown {
        let Some(mat) = mats.get(template.pieces[i].material) else { continue };
        // Drawn as ground by `bend_template` instead.
        if stand_in.ground_for(mat).is_some() {
            continue;
        }
        // Without colour or more UV sets: a road template's second layer is its base texture again
        // (`asphalt_*.tobj` as base and as over), so they would change nothing and cost 24 bytes a vertex.
        let piece = memo.get_plain(template, i);
        for k in (0..copies).filter(|k| sel.has(*k as u32)) {
            out.bent.add(mat, params, &piece, k as u32);
        }
    }
}

/// Bends a road's railing (barrier, wall, guardrail) along one side of it.
///
/// Source: the road item's three railing slots per side (model token and
/// offset; SCS modding wiki map format, TruckLib `Road`) and the
/// `railing_model` units in `def/world/railing*.sii`. Our own rules, which the
/// public sources leave open: the offset counts outward from the line the road template is laid from
/// (centre line plus the look's `road_offset`: on the I-40 Colorado River bridge that puts
/// the side rail on the deck edge and the deck under the whole road); a model with sized parts (`center5m`, `center15m`) repeats
/// its 15 m centre part on a road of 12 m or more, else its 5 m one, stretched
/// to fill the length. Not built yet: the `start`/`end` parts where a railing
/// stops, and the `col` parts (bridge columns).
#[allow(clippy::too_many_arguments)]
pub(crate) fn bend_railing(a: &Node, b: &Node, length: f64, model: &Model, look: u64, side: Side, offset: f32, memo: &PieceMemo, out: &mut Built) {
    let Some(mats) = model.desc.materials.get(model.look_index(look)) else { return };
    let names: Vec<String> = model.part_names.iter().map(|t| wts_formats::token_text(*t)).collect();
    let want = if length >= 12.0 && names.iter().any(|n| n == "center15m") { "center15m" } else { "center5m" };
    let sized = names.iter().any(|n| n == want);
    let shown: Vec<usize> = (0..model.pieces.len()).filter(|i| !sized || names[model.pieces[*i].part] == want).collect();
    let (mut z_lo, mut z_hi) = (f32::MAX, f32::MIN);
    for p in shown.iter().flat_map(|i| &model.pieces[*i].positions) {
        z_lo = z_lo.min(p[2]);
        z_hi = z_hi.max(p[2]);
    }
    if z_lo >= z_hi {
        return;
    }
    let span = (z_hi - z_lo).max(0.5);
    let copies = ((length / f64::from(span)).round() as usize).clamp(1, 4000);
    let params = out.bent.add_params(BendParams {
        kind: if side == Side::Left { KIND_TEMPLATE_LEFT } else { KIND_TEMPLATE_RIGHT },
        copies: copies as u32,
        z_hi,
        div: span,
        offset,
        curve: CurveRec::from_nodes(a, b).with_node_roll(a, b),
        ..Default::default()
    });
    for i in shown {
        let Some(mat) = mats.get(model.pieces[i].material) else { continue };
        let piece = memo.get(model, i);
        for k in 0..copies {
            out.bent.add(mat, params, &piece, k as u32);
        }
    }
}

/// How far a template reaches from the road's centre line on its own side
/// (`.0`, from the largest `x + offset`) and across it (`.1`, from the
/// smallest), counting only the parts the road's `variant` shows. A template
/// that spans the whole road (an asymmetric `template_right` with no
/// `template_left`) reaches different distances on the two sides.
pub(crate) fn template_reach(template: &Model, variant: u64, offset: f32) -> (f32, f32) {
    let variant = template.variant_index(variant);
    let (mut lo, mut hi) = (0.0f32, 0.0f32);
    for p in template.pieces.iter().filter(|p| template.shows(variant, p.part)).flat_map(|p| &p.positions) {
        lo = lo.min(p[0] + offset);
        hi = hi.max(p[0] + offset);
    }
    (hi, -lo)
}

/// The extra parts a road item switches on for one side: collision parts and overlay parts (O4, interim: none) left out.
pub(crate) fn shown_additional_parts(tokens: impl Iterator<Item = u64>, name: &dyn Fn(u64) -> String) -> Vec<u64> {
    tokens.filter(|t| {
        let n = name(*t);
        !is_collision_part(&n) && !is_overlay_part(&n)
    }).collect()
}

/// Largest and smallest x of a road template over its shown pieces, model space (terrain-complete.md 3.2: decal and
/// transparent pieces are left out; the `tran` part is the transparent one, collision parts are not drawn).
pub(crate) fn template_range(template: &Model, look: u64, variant: u64, is_decal: &dyn Fn(&str) -> bool) -> crate::terrain_rules::TemplateRange {
    let (look, variant) = (template.look_index(look), template.variant_index(variant));
    let mats = template.desc.materials.get(look);
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for p in template.pieces.iter().filter(|p| template.shows(variant, p.part)) {
        let name = wts_formats::token_text(template.part_names[p.part]);
        if name.contains("tran") || name.starts_with("coll") || mats.and_then(|m| m.get(p.material)).is_some_and(|m| is_decal(m)) {
            continue;
        }
        for v in &p.positions {
            lo = lo.min(v[0]);
            hi = hi.max(v[0]);
        }
    }
    if lo > hi {
        return crate::terrain_rules::TemplateRange { min_x: 0.0, max_x: 0.0 };
    }
    crate::terrain_rules::TemplateRange { min_x: lo, max_x: hi }
}

/// The shown, non-decal pieces of one road edge model as `[short road, road of 10 m or more]` (variant picked as
/// [`edge_width_pair`] does), for `terrain_rules::edge_model_extent` (terrain-edges.md round 5).
pub(crate) fn edge_piece_pair(vfs: &Vfs, edges: &BTreeMap<String, wts_formats::sii::Unit>, key: &str) -> Option<[Vec<crate::terrain_rules::EdgePiece>; 2]> {
    let u = edges.get(key)?;
    let m = Model::load(vfs, u.get("model")?).ok()?;
    let mats = m.desc.materials.first();
    let pieces = |variant: Option<&str>| -> Vec<crate::terrain_rules::EdgePiece> {
        let v = m.variant_index(variant.map_or(0, |s| wts_formats::token(s.trim())));
        m.pieces
            .iter()
            .filter(|p| m.shows(v, p.part) && crate::terrain_rules::is_shown_edge_part(&wts_formats::token_text(m.part_names[p.part])))
            .filter(|p| !p.positions.is_empty())
            .map(|p| crate::terrain_rules::EdgePiece {
                min_x: p.positions.iter().map(|q| q[0]).fold(f32::INFINITY, f32::min),
                max_x: p.positions.iter().map(|q| q[0]).fold(f32::NEG_INFINITY, f32::max),
                decal: mats.and_then(|ms| ms.get(p.material)).is_some_and(|mat| is_decal(vfs, mat)),
            })
            .collect()
    };
    let (v5, v15) = (u.get("variant_5"), u.get("variant_15"));
    Some([pieces(v5.or(v15)), pieces(v15.or(v5))])
}

/// Where a road's two terrain strips start, `[right, left]` metres from the centre line (terrain-complete.md 3.2 and
/// 12b): half the median (the look's centre offset) plus the template's outer edge plus the edge model's extent. `None`
/// without a right template (the left rule reads it too); the caller keeps its own reach then.
pub(crate) fn strip_starts(half_median: f32, right: Option<crate::terrain_rules::TemplateRange>, left: Option<crate::terrain_rules::TemplateRange>, edge_right_right: Option<&[crate::terrain_rules::EdgePiece]>, edge_left_left: Option<&[crate::terrain_rules::EdgePiece]>, edge_right_left: Option<&[crate::terrain_rules::EdgePiece]>) -> Option<[f32; 2]> {
    let r = right?;
    Some([crate::terrain_rules::right_strip_start(half_median, r, edge_right_right), crate::terrain_rules::left_strip_start(half_median, left, r, edge_left_left, edge_right_left)])
}

/// Whether the material draws a decal layer (`decal` in its effect): a soft strip laid over the ground,
/// which has no body of its own. Read once per material path and remembered for the run.
/// Width of one road edge model (def `width`, else the model's reach along x) as `[short road, road of 10 m or more]`.
/// The reach is read over the pieces the road draws: the variant the edge is drawn with (`variant_15` on a road of
/// 10 m or more, else `variant_5`, as `sidewalk::road_edges` picks), not every variant of the model: `sidewalk_us.pmd`
/// holds the 2 m and the 4 m sidewalk side by side and reads 4.3 m over all of them (a03, 2026-12-07).
pub(crate) fn edge_width_pair(vfs: &Vfs, edges: &BTreeMap<String, wts_formats::sii::Unit>, key: &str) -> Option<[f32; 2]> {
    let u = edges.get(key)?;
    let fixed = u.get("width").and_then(|w| w.trim().parse::<f32>().ok());
    let m = if fixed.is_none() { Model::load(vfs, u.get("model")?).ok() } else { None };
    let reach = |variant: Option<&str>| -> Option<f32> {
        if let Some(w) = fixed {
            return Some(w);
        }
        let m = m.as_ref()?;
        let v = m.variant_index(variant.map_or(0, |s| wts_formats::token(s.trim())));
        Some(m.pieces.iter().filter(|p| m.shows(v, p.part)).flat_map(|p| &p.positions).map(|q| q[0]).fold(0.0f32, f32::max))
    };
    let (v5, v15) = (u.get("variant_5"), u.get("variant_15"));
    Some([reach(v5.or(v15))?, reach(v15.or(v5))?])
}

pub(crate) fn is_decal(vfs: &Vfs, mat: &str) -> bool {
    static MEMO: std::sync::OnceLock<std::sync::Mutex<HashMap<String, bool>>> = std::sync::OnceLock::new();
    let memo = MEMO.get_or_init(Default::default);
    if let Some(v) = memo.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(mat) {
        return *v;
    }
    let v = wts_formats::material::Material::load(vfs, mat.split('#').next().unwrap_or(mat)).is_ok_and(|m| m.effect.contains("decal"));
    memo.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(mat.to_string(), v);
    v
}

/// [`template_reach`] without the decal pieces: where the template's own surface ends. The ground of the
/// road's side starts here and runs under the decal strips that hang past it (the edge layers
/// `eut2.*.decal.over` reach 0.5 to 0.6 m past the lane surface; with the ground starting at their outer
/// edge, the sky showed through them once they were blended). A template of decals only keeps its full reach.
pub(crate) fn template_solid_reach(template: &Model, look: u64, variant: u64, offset: f32, is_decal: &dyn Fn(&str) -> bool) -> (f32, f32) {
    let (look, variant_index) = (template.look_index(look), template.variant_index(variant));
    let Some(mats) = template.desc.materials.get(look) else { return template_reach(template, variant, offset) };
    let (mut lo, mut hi) = (0.0f32, 0.0f32);
    for p in template.pieces.iter().filter(|p| template.shows(variant_index, p.part)) {
        if mats.get(p.material).is_some_and(|m| is_decal(m)) {
            continue;
        }
        for v in &p.positions {
            lo = lo.min(v[0] + offset);
            hi = hi.max(v[0] + offset);
        }
    }
    if hi <= 0.0 && lo >= 0.0 {
        return template_reach(template, variant, offset);
    }
    (hi, -lo)
}

/// The cross-section of a terrain strip: profile, its coefficient.
#[derive(Clone, Copy)]
pub(crate) struct Section<'a> {
    pub(crate) profile: Option<&'a Profile>,
    pub(crate) coef: f32,
    /// The cross-section at the strip's first node, when the terrain before
    /// it in the chain has another: that one's profile and coefficient. The
    /// strip then runs from it to its own at the last node (linear), so two
    /// strips in a row meet without a step. Source: the terrain item's
    /// "previous profile" fields (rw-scsmap `TerrainSide`); a road takes them
    /// from the road that ends at its first node.
    pub(crate) from: Option<(Option<&'a Profile>, f32)>,
}

/// A terrain strip beside a curve: from `inner` metres off the centre line,
/// `size` metres outward, on `side`. Columns follow the terrain profile (the
/// quad grid's `size_x`), heights follow the profile along the frame's up, and
/// author-moved vertices (`quad_offset`, absolute, relative to `a`) replace
/// the computed position. Material per cell is the majority of the cell's
/// corner values in `quads` (see `terrain::cell_materials`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn terrain_strip(a: &Node, b: &Node, length: f64, inner: f64, size: f64, side: Side, sec: Section, quads: &wts_formats::map::common::QuadInfo, mats: &[String], per_corner: bool, noise: terrain::SideNoise, rows: Option<usize>, own_edge: bool, out: &mut Built) {
    if size <= 0.1 || mats.is_empty() {
        return;
    }
    let (qx, qy) = (usize::from(quads.size_x), usize::from(quads.size_y));
    // Cross-section vertices: (distance from the strip's inner edge, height).
    let cross: Vec<(f32, f32)> = match sec.profile {
        Some(p) => p.vertices(size as f32).into_iter().map(|(d, _)| (d, terrain::height(Some(p), sec.coef, d, size as f32))).collect(),
        None => {
            let n = if qx > 0 { qx } else { ((size / 4.0).ceil() as usize).clamp(1, 64) };
            (0..=n).map(|c| (size as f32 * c as f32 / n as f32, 0.0)).collect()
        }
    };
    let across = cross.len() - 1;
    // Moved vertices need the stored grid; a terrain item draws its rows from the step bits (`terrain::terrain_rows`,
    // the stock row count, so noise and joins fall on the same rows); otherwise subdivide long strips.
    let moved = qy > 0 && !quads.offsets.is_empty();
    let along = match rows {
        _ if moved => qy,
        Some(n) => n.clamp(1, 256),
        None => ((length / 4.0).ceil() as usize).max(qy).clamp(1, 256),
    };
    let sign = if side == Side::Right { 1.0 } else { -1.0 };
    let a0 = dpos(a);
    let mut pts = Vec::with_capacity((along + 1) * (across + 1));
    // Join (spec terrain-noise.md 3): over the first K stored rows the profile blends from the previous one by
    // smoothstep, column distances linearly; K = 0 (road sides) keeps the strip-long linear blend. Drawn rows map to
    // stored rows by length when the grids differ.
    let row_scale = if qy > 0 { qy as f64 / along as f64 } else { 1.0 };
    let k_drawn = if noise.join_rows > 0 { ((noise.join_rows as f64 / row_scale).round() as usize).max(1) } else { 0 };
    let prev_cross: Option<Vec<f32>> = sec.from.and_then(|(p0, _)| p0).map(|p0| p0.vertices(size as f32).into_iter().map(|(d, _)| d).collect()).filter(|v: &Vec<f32>| v.len() == cross.len());
    for r in 0..=along {
        let t = r as f64 / along as f64;
        let (p, right, up, _) = frame(a, b, t);
        for (c, &(d, h)) in cross.iter().enumerate() {
            let (d, h) = match sec.from {
                Some((p0, c0)) if k_drawn > 0 => {
                    let lin = (r as f32 / k_drawn as f32).min(1.0);
                    let d = prev_cross.as_ref().map_or(d, |pc| pc[c] + (d - pc[c]) * lin);
                    let prev = terrain::height(p0, c0, d, size as f32);
                    (d, prev + (h - prev) * terrain::join_weight(r, k_drawn))
                }
                Some((p0, c0)) => (d, terrain::height(p0, c0, d, size as f32) * (1.0 - t as f32) + h * t as f32),
                None => (d, h),
            };
            let mut w = p + right * (sign * (inner + f64::from(d)));
            // Noise (spec terrain-noise.md 1, 2): world-locked, vertical, after the profile height.
            let h = if noise.factor > 0.0 && terrain::noisy(r, c, along, k_drawn, noise.quiet) { h + terrain::noise(w.x, w.z) * noise.factor } else { h };
            w += up * f64::from(h);
            if moved && c <= qx {
                if let Some(o) = terrain::quad_offset(quads, r as u16, c as u16) {
                    let moved_to = a0 + DVec3::new(f64::from(o[0]), f64::from(o[1]), f64::from(o[2]));
                    // A fan point can lie 80 m out (Barstow); only a broken record lands past the limit.
                    if moved_to.distance(w) < crate::sidewalk::MOVED_LIMIT {
                        w = moved_to;
                    }
                }
            }
            // The inner row stays up only where it is the edge of the strip's own road. A terrain
            // item's inner row lies on other ground (a road strip's lowered outer row at Barstow,
            // -95835, 12537), and left up it showed the sky through a 3 cm step.
            if c > 0 || !own_edge {
                w.y -= GROUND_DROP;
            }
            pts.push(w);
        }
    }
    // Per-vertex normals (spec terrain-complete 5): interior rows by central differences (5.1; side flag 0 on the right
    // side, 1 on the left, as the columns run the other way), the first and last row from the item's start and end frame
    // (5.2), stored normals last (5.4). There is no 50/50 average with the road edge's normal (5.4).
    let w1 = across + 1;
    let stored: Vec<(u32, [f32; 3])> = quads.normals.iter().map(|o| ((u32::from(o.y) << 16) | u32::from(o.x), [o.value.x, o.value.y, o.value.z])).collect();
    let nrm = grid_normals(&pts, a0, a.rotation, b.rotation, along, across, u8::from(side == Side::Left), &stored);
    // Material and corner colours of each cell from its stored quad word (spec format-unknowns, answers 2026-12-07):
    // A, B or the A+B pair, the corner tints in rgb and the B amount in alpha (`terrain::drawn_cell_paint`).
    let plain = [[128, 128, 128, 0]; 4];
    for r in 0..along {
        for c in 0..across {
            let (key, col) = {
                let (key, mut col) = terrain::drawn_cell_paint(&quads.quads, qx, qy, along, across, r, c, per_corner, mats, &quads.colors).unwrap_or_else(|| (mats[0].clone(), plain));
                // Terrain-complete 6.3: on a drawn grid equal to the stored one, each corner's alpha is its flag bit.
                if per_corner && (along, across) == (qy, qx) {
                    if let Some(&word) = quads.quads.get(r * qx + c) {
                        corner_alphas(word, &mut col);
                    }
                }
                (key, col)
            };
            let batch = out.batches.entry(key).or_default();
            // Another builder may have put colourless vertices in the same batch: neutral colour for those.
            batch.col.resize(batch.pos.len(), [128; 4]);
            let base = batch.pos.len() as u32;
            let quad = [(0, 0), (0, 1), (1, 0), (1, 1)].map(|(dr, dc)| pts[(r + dr) * (across + 1) + c + dc]);
            let qn = [(0, 0), (0, 1), (1, 0), (1, 1)].map(|(dr, dc)| nrm[(r + dr) * w1 + c + dc]);
            for ((w, n), k) in quad.into_iter().zip(qn).zip(col) {
                batch.pos.push((w - out.anchor).as_vec3().to_array());
                batch.nrm.push(n.as_vec3().to_array());
                batch.uv.push(ground_uv(out.anchor, w));
                batch.col.push(terrain::with_grey(k, w.x, w.z));
            }
            batch.idx.extend(terrain::quad_indices(quad).map(|i| base + i));
        }
    }
}

/// Writes each corner's vertex alpha from the quad word's flag bits (terrain-complete.md 6.3: 255 when the corner takes B,
/// else 0). `col` is in strip order (row, column) = (0,0), (0,1), (1,0), (1,1), which are corners k0, k2, k1, k3.
pub(crate) fn corner_alphas(word: u32, col: &mut [[u8; 4]; 4]) {
    for (c, k) in col.iter_mut().zip([0, 2, 1, 3]) {
        c[3] = crate::terrain_rules::corner_alpha(word, k, false);
    }
}

/// The normals of a strip grid (`pts` row-major, `along + 1` rows of `across + 1`): terrain-complete.md 5.1 for the
/// interior rows, 5.2 for the first and last row with the start and end node rotations (`[w, x, y, z]`), via
/// `terrain_rules`, then the stored normals (5.4). Positions are taken relative to `origin` in f32.
pub(crate) fn grid_normals(pts: &[DVec3], origin: DVec3, start: [f32; 4], end: [f32; 4], along: usize, across: usize, flag: u8, stored: &[(u32, [f32; 3])]) -> Vec<DVec3> {
    use crate::terrain_rules::{edge_row_normals, interior_normals};
    let v: Vec<[f32; 3]> = pts.iter().map(|p| (*p - origin).as_vec3().to_array()).collect();
    let w1 = across + 1;
    let mut n = interior_normals(&v, along, across, flag);
    let first = edge_row_normals(&v[..w1], start);
    let last = edge_row_normals(&v[along * w1..(along + 1) * w1], end);
    n[..w1].copy_from_slice(&first);
    n[along * w1..].copy_from_slice(&last);
    crate::terrain_rules::apply_stored_normals(&mut n, along, across, stored);
    n.into_iter().map(|x| DVec3::new(f64::from(x[0]), f64::from(x[1]), f64::from(x[2]))).collect()
}

/// Tessellates a bezier patch into per-material batches.
///
/// The control points are offsets from the node in world axes: the node's
/// rotation is not applied. Measured on stock ETS2 data at Roma: with the
/// rotation applied a patch of a rotated node swings away from the roads it
/// was drawn between and leaves a hole (the largest in the city, about
/// 80 m across); without it the patch meets its neighbors.
fn patch(p: &wts_formats::map::items::BezierPatch, node: &Node, mats: &[String], out: &mut Built) {
    if mats.is_empty() {
        return;
    }
    let origin = dpos(node);
    let cp: Vec<DVec3> = p.control_points.iter().map(|c| origin + DVec3::new(f64::from(c.x), f64::from(c.y), f64::from(c.z))).collect();
    let bern = |t: f64| {
        let u = 1.0 - t;
        [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t]
    };
    let dbern = |t: f64| {
        let u = 1.0 - t;
        [-3.0 * u * u, 3.0 * u * u - 6.0 * u * t, 6.0 * u * t - 3.0 * t * t, 3.0 * t * t]
    };
    let (nx, nz) = (usize::from(p.x_tessellation.clamp(2, 16)), usize::from(p.z_tessellation.clamp(2, 16)));
    let mut verts = Vec::with_capacity((nx + 1) * (nz + 1));
    for r in 0..=nz {
        for c in 0..=nx {
            let (s, t) = (c as f64 / nx as f64, r as f64 / nz as f64);
            let (bs, bt, ds, dt) = (bern(s), bern(t), dbern(s), dbern(t));
            let (mut pt, mut du, mut dv) = (DVec3::ZERO, DVec3::ZERO, DVec3::ZERO);
            for j in 0..4 {
                for i in 0..4 {
                    let q = cp[j * 4 + i];
                    pt += q * bs[i] * bt[j];
                    du += q * ds[i] * bt[j];
                    dv += q * bs[i] * dt[j];
                }
            }
            let mut n = dv.cross(du).try_normalize().unwrap_or(DVec3::Y);
            if n.y < 0.0 {
                n = -n;
            }
            pt.y -= GROUND_DROP;
            verts.push(((pt - out.anchor).as_vec3().to_array(), n.as_vec3().to_array(), ground_uv(out.anchor, pt)));
        }
    }
    // Keep triangles facing up whichever way the control grid runs.
    let mut mesh = Batch::default();
    mesh.grid(nx, nz, verts);
    if mesh.idx.len() >= 3 {
        let i = &mesh.idx;
        let (p0, p1, p2) = (Vec3::from(mesh.pos[i[0] as usize]), Vec3::from(mesh.pos[i[1] as usize]), Vec3::from(mesh.pos[i[2] as usize]));
        if (p1 - p0).cross(p2 - p0).y < 0.0 {
            for tri in mesh.idx.chunks_exact_mut(3) {
                tri.swap(1, 2);
            }
        }
    }
    // Painted: each cell goes to the material most of its corners carry.
    let cells = if mats.len() >= 2 && p.terrain.quads.len() == (nx + 1) * (nz + 1) { terrain::cell_materials(&p.terrain.quads, nx, nz) } else { vec![0; nx * nz] };
    for (m, name) in mats.iter().enumerate() {
        if !cells.contains(&m) {
            continue;
        }
        let b = out.batches.entry(name.clone()).or_default();
        let base = b.pos.len() as u32;
        b.col.resize(b.pos.len(), [128; 4]);
        // The same noise grey as the other ground builders (spec terrain-vertex-colour.md 2), read at each vertex.
        b.col.extend(mesh.pos.iter().map(|v| terrain::with_grey([128; 4], out.anchor.x + f64::from(v[0]), out.anchor.z + f64::from(v[2]))));
        b.pos.extend_from_slice(&mesh.pos);
        b.nrm.extend_from_slice(&mesh.nrm);
        b.uv.extend_from_slice(&mesh.uv);
        // Six indices a cell, in the order `grid` wrote them.
        for (cell, tris) in cells.iter().zip(mesh.idx.chunks_exact(6)) {
            if *cell == m {
                b.idx.extend(tris.iter().map(|i| base + i));
            }
        }
    }
}

/// Ground used when a terrain token does not resolve, so quad indices keep their
/// meaning and the patch still draws.
const FALLBACK_GROUND: &str = "/umatlib/ground/ground/grass_01_dry_w_tg0.mat";

pub(crate) fn terrain_profile(defs: &WorldDefs, token: &str) -> Option<Profile> {
    defs.terrain_profiles.get(token).and_then(Profile::parse)
}

pub(crate) fn terrain_mat(defs: &WorldDefs, token: &str) -> String {
    defs.terrain_materials.get(token).and_then(|u| u.get("path")).map_or_else(|| FALLBACK_GROUND.to_string(), str::to_string)
}

/// [`terrain_mat`] with the def `color` folded in as a tint (terrain-complete.md 6.3a, 6.3c: the first-material colour
/// vec, linear; no `color` is (1, 1, 1)). Per-slot tint: RUN TC-R3d, stays open.
pub(crate) fn terrain_mat_tinted(defs: &WorldDefs, token: &str) -> String {
    let c = terrain::def_color_linear(defs.terrain_materials.get(token).and_then(|u| u.get("color")));
    terrain::tint_key(&terrain_mat(defs, token), [c[0], c[1], c[2]])
}

/// Keys of an item's materials, each with its own def colour (terrain-complete.md 6.3d TC-R3d.1: slot tint A / B).
pub(crate) fn terrain_mats(defs: &WorldDefs, materials: &[wts_formats::map::common::QuadMaterial]) -> Vec<String> {
    materials.iter().map(|m| terrain_mat_tinted(defs, &m.material.to_string())).collect()
}

/// A [`ModelWant::variant`] that is no variant: only the parts in `parts` are drawn
/// (railing building models, laid part by part; see `items.rs`).
pub(crate) const ONLY_PARTS: u64 = u64::MAX;

pub(crate) struct ModelWant {
    pub(crate) pmd: String,
    pub(crate) look: u64,
    pub(crate) variant: u64,
    pub(crate) parts: Vec<u64>,
    /// The item's colour variant: (part name pattern, sRGB colour), see [`tinted`].
    pub(crate) tints: Vec<(String, [u8; 3])>,
    /// Material numbers (in the look) that are not drawn: stand-in pieces built as ground (standin.rs).
    pub(crate) hide: Vec<u32>,
    /// What the physics world gets for this model (spec world-content-2 22.4).
    pub(crate) body: Body,
    pub(crate) instance: Instance,
    /// Uid of the prefab map item this model is, 0 for anything else (see [`Built::item`]).
    pub(crate) item: u64,
    /// Plant grey tint byte (vegetation-complete R30, the colour of R29 hi word 0), 0 for a model that has none.
    pub(crate) grey: u8,
}

/// Mass of a dynamic sign whose unit gives none (spec world-content-2 22.4 item 1.2).
pub(crate) const SIGN_DEFAULT_MASS: f32 = 100.0;

/// The physics body of a placed model (spec world-content-2 22.4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Body {
    /// Fixed collision shapes that never move: model and prefab items, static signs, roads.
    Static,
    /// A free rigid body of this many kilograms (22.4 item 1): stock knocks it aside when hit, so it gets no fixed
    /// shape; the drive builds it from the model's collision parts.
    Free(f32),
    /// A part of the free body placed just before it: a sign's template stand and boards (22.4 item 5).
    FreePart,
    /// No body at all: road-side models of a road look (22.4 item 1.4) and signs with item flag bit 30 (22.4 item 6).
    /// Drawn only.
    None,
}

/// The material name a model part draws with under a colour variant: the material plus the
/// `#rrggbb` suffix the renderer multiplies by (as painted terrain does), when a pattern of
/// the variant matches the part's name. A pattern is a part name with an optional `*` at
/// either end (`*_c1` is every part whose name ends in `_c1`). The first match wins.
pub(crate) fn tinted<'a>(mat: &'a str, part: u64, tints: &[(String, [u8; 3])]) -> std::borrow::Cow<'a, str> {
    if tints.is_empty() {
        return mat.into();
    }
    let name = wts_formats::token_text(part);
    let hit = tints.iter().find(|(p, _)| match (p.strip_prefix('*'), p.strip_suffix('*')) {
        (Some(tail), None) => name.ends_with(tail),
        (None, Some(head)) => name.starts_with(head),
        (Some(_), Some(_)) => name.contains(p.trim_matches('*')),
        // `mat:<material path>`: this material on any part (the body paint of a parked vehicle, `content.rs`).
        (None, None) => p.strip_prefix("mat:").map_or(name == *p, |m| m == mat),
    });
    match hit {
        Some((_, [r, g, b])) if [*r, *g, *b] != [255; 3] => format!("{mat}#{r:02x}{g:02x}{b:02x}").into(),
        _ => mat.into(),
    }
}

/// What a region holds before any model is resolved or mesh cooked: the
/// models to place and the meshes built from curves, both in `f64` world
/// coordinates. The whole-area [`build`] and the per-sector build
/// ([`crate::sector`]) both start from this, so they place and bend alike.
pub(crate) struct Gathered {
    pub(crate) wants: Vec<ModelWant>,
    pub(crate) builds: Vec<Built>,
    pub(crate) stats: Stats,
    pub(crate) missing: HashSet<String>,
    /// The small plants of a sector build (see `detail.rs`); empty for a whole-area build.
    pub(crate) detail: crate::detail::DetailSet,
    /// Collision of the curve items (`curve_coll.rs`).
    pub(crate) curve_coll: crate::curve_coll::CurveColl,
}

/// Box of a cooked model (`min`, `max`), by `.pmd` path.
pub(crate) type Sizes<'a> = &'a (dyn Fn(&str) -> Option<([f32; 3], [f32; 3])> + Sync);

/// Collects and builds everything `region` owns from loaded sectors.
#[allow(clippy::too_many_arguments)]
pub(crate) fn gather(vfs: &Vfs, jobs: &Jobs, defs: &WorldDefs, ground: &crate::sidewalk::GroundDefs, map: &Loaded, region: Region, sizes: Sizes<'_>, plant_cap: usize, memo: &PieceMemo) -> Gathered {
    let mut stats = Stats::default();
    let mut missing: HashSet<String> = HashSet::new();
    let mut wants: Vec<ModelWant> = Vec::new();
    let curve_coll: crate::curve_coll::CurveColl;
    let mut prefabs = Vec::new();
    let mut roads = Vec::new();
    // Uid of each road in `roads`, in step.
    let mut road_uids: Vec<u64> = Vec::new();
    // Roads a neighbor sector builds that pass close by: they go into the road index only.
    let mut edge_roads = Vec::new();
    let mut terrains = Vec::new();
    // Item flags of each road and terrain item by its node pair: noise levels and join rows; on terrain, bit 18 turns on per-corner quad mode (`terrain::PER_CORNER_MODE`).
    let mut item_flags: HashMap<(u64, u64), u32> = HashMap::new();
    let mut model_grounds: Vec<Built> = Vec::new();
    let mut patches = Vec::new();
    let mut clock = StageClock::new();
    let mut stage_ms = Vec::new();
    // Side profiles (right, left: token, coefficient) of the road that ends at each node.
    let mut road_ends = HashMap::new();
    let mut end_looks: HashMap<u64, (u64, [u64; 2])> = HashMap::new();
    {
        wts_trace::zone!("world collect");
        for item in &map.items {
            if let ItemData::Road(r) = &item.data {
                road_ends.insert(r.node1_uid, [(r.right_profile, r.right_profile_coef), (r.left_profile, r.left_profile_coef)]);
                // The look of the road that ends at each node: its template looks (hand-over, roads-complete R1.6).
                end_looks.insert(r.node1_uid, (r.road_look.0, [r.right_template_look.0, r.left_template_look.0]));
            }
        }
        for item in &map.items {
            match &item.data {
                ItemData::Model(m) => {
                    let Some(node) = map.node(m.node_uid) else { continue };
                    if !region.holds(node_position(node)) {
                        continue;
                    }
                    *stats.items.entry("Model").or_default() += 1;
                    let token = m.model.to_string();
                    let Some(lods) = defs.model_lods(&token) else {
                        missing.insert(format!("model def {token}"));
                        continue;
                    };
                    let s = Vec3::new(m.scale.x, m.scale.y, m.scale.z);
                    let s = if s.length_squared() < 1e-6 { Vec3::ONE } else { s };
                    let parts = wts_formats::optional_parts(&m.additional_parts.iter().map(|t| t.0).collect::<Vec<u64>>(), item.header.flags & wts_formats::MODEL_REDUCE_PARTS != 0);
                    let inst = basis(dquat(node.rotation).as_quat(), s);
                    // Parts named `terrain_*` are ground in the item's terrain material (standin.rs).
                    let mut hide = Vec::new();
                    if m.terrain_material.0 != 0 {
                        let mat = crate::terrain::keyed(&[terrain_mat_tinted(defs, &m.terrain_material.to_string())], &[m.terrain_color]).swap_remove(0);
                        if let Some((built, mats)) = crate::standin::model_ground(vfs, &lods[0].1, m.look.0, m.variant.0, &parts, &mat, dpos(node), glam::Mat3::from_cols_array_2d(&inst)) {
                            hide = mats;
                            if !built.is_empty() {
                                model_grounds.push(built);
                            }
                        }
                    }
                    wants.push(ModelWant { grey: 0, item: 0,
                        pmd: lods[0].1.clone(),
                        look: m.look.0,
                        variant: m.variant.0,
                        // The item's own extra parts (map format: the model item's additional parts list,
                        // TruckLib `Model.AdditionalParts`): brand dressing such as the `_taco` roof and
                        // signs of `co_fastfood1`, which no variant shows. Left out until 2026-12-06.
                        parts,
                        // Colour variant: bits 8-15 of the item's flags hold its number, counted from one, in
                        // the model definition's `color_variant` list (measured on the stock map: the
                        // `_cofibreak` fast food has 5 and `adv_cofibreak` is entry 4 from zero; the
                        // `_burger` one has 2 and `burger` is entry 1).
                        tints: match (item.header.flags >> 8) & 0xff {
                            0 => Vec::new(),
                            n => defs.model_colors(&token, n as usize - 1),
                        },
                        hide,
                        body: Body::Static,
                        instance: Instance { position: node_position(node), basis: inst },
                    });
                }
                ItemData::Prefab(p) => {
                    let Some(node) = p.head.node_uids.first().and_then(|u| map.node(*u)) else { continue };
                    if !region.holds(node_position(node)) {
                        continue;
                    }
                    *stats.items.entry("Prefab").or_default() += 1;
                    let token = p.head.model.to_string();
                    let Some(u) = defs.prefabs.get(&token) else {
                        missing.insert(format!("prefab def {token}"));
                        continue;
                    };
                    let (Some(pmd), Some(ppd)) = (u.get("model_desc"), u.get("prefab_desc")) else { continue };
                    let look = match map.data.get(&item.header.uid) {
                        Some(DataPayload::Prefab(d)) => d.look.0,
                        _ => 0,
                    };
                    prefabs.push((p.clone(), node.clone(), pmd.to_string(), ppd.to_string(), look, item.header.flags, item.header.uid));
                }
                ItemData::Road(r) => {
                    let (Some(a), Some(b)) = (map.node(r.node0_uid), map.node(r.node1_uid)) else { continue };
                    if !region.holds_curve(node_position(a), node_position(b)) {
                        if region.near_curve(node_position(a), node_position(b)) {
                            let data = match map.data.get(&item.header.uid) {
                                Some(DataPayload::Road(d)) => Some(d.clone()),
                                _ => None,
                            };
                            edge_roads.push((r.clone(), a.clone(), b.clone(), data));
                        }
                        continue;
                    }
                    *stats.items.entry("Road").or_default() += 1;
                    let data = match map.data.get(&item.header.uid) {
                        Some(DataPayload::Road(d)) => Some(d.clone()),
                        _ => None,
                    };
                    item_flags.insert((r.node0_uid, r.node1_uid), item.header.flags);
                    roads.push((r.clone(), a.clone(), b.clone(), data));
                    road_uids.push(item.header.uid);
                }
                ItemData::Terrain(t) => {
                    let (Some(a), Some(b)) = (map.node(t.node0_uid), map.node(t.node1_uid)) else { continue };
                    if !region.holds_curve(node_position(a), node_position(b)) {
                        continue;
                    }
                    *stats.items.entry("Terrain").or_default() += 1;
                    item_flags.insert((t.node0_uid, t.node1_uid), item.header.flags);
                    terrains.push((t.clone(), a.clone(), b.clone()));
                }
                ItemData::BezierPatch(p) => {
                    let Some(n) = map.node(p.node_uid) else { continue };
                    if !region.holds(node_position(n)) {
                        continue;
                    }
                    *stats.items.entry("BezierPatch").or_default() += 1;
                    patches.push((p.clone(), n.clone()));
                }
                other => {
                    let anchor = other.node_uids().first().and_then(|u| map.node_pos(*u));
                    if anchor.is_some_and(|p| region.holds(p)) {
                        *stats.items.entry(other.name()).or_default() += 1;
                    }
                }
            }
        }
    }
    clock.mark(&mut stage_ms, "collect");
    let mut stand_in_builds: Vec<Built> = Vec::new();
    // Prefab placement from each descriptor's origin node.
    {
        wts_trace::zone!("world prefabs");
        let ppds: Vec<String> = prefabs.iter().map(|p| p.3.clone()).collect::<HashSet<_>>().into_iter().collect();
        let descs: HashMap<String, Option<wts_formats::ppd::Descriptor>> = ppds
            .iter()
            .cloned()
            .zip(jobs.map(&ppds, 4, &|ppd| vfs.read(ppd).ok().and_then(|b| wts_formats::ppd::parse(&b).ok())))
            .collect();
        let cities = if prefabs.iter().any(|q| q.5 & (1 << 19) != 0) { crate::map::city_states(vfs, map) } else { Vec::new() };
        for (p, node, pmd, ppd, look, flags, uid) in &prefabs {
            let Some(Some(desc)) = descs.get(ppd) else {
                missing.insert(format!("ppd {ppd}"));
                continue;
            };
            let Some(origin) = desc.nodes.get(usize::from(p.head.origin_index)) else { continue };
            let dir = Vec3::from(origin.direction);
            let ppd_yaw = f64::from((-dir.x).atan2(-dir.z));
            let rot = dquat(node.rotation) * DQuat::from_rotation_y(-ppd_yaw);
            let at = dpos(node) - rot * DVec3::from(Vec3::from(origin.position).as_dvec3());
            // Ground stand-in pieces leave the model and are built as ground (standin.rs).
            let data = match map.data.get(uid) {
                Some(DataPayload::Prefab(d)) => Some(&**d),
                _ => None,
            };
            let hide = match crate::standin::prefab_ground(vfs, defs, &crate::standin::Placed { prefab: p, data, desc, pmd, look: *look, at, rot, flags: *flags }) {
                Some((built, hide)) => {
                    let mut built = built;
                    built.item = *uid;
                    stand_in_builds.push(built);
                    hide
                }
                None => Vec::new(),
            };
            wants.push(ModelWant { grey: 0, item: *uid,
                pmd: pmd.clone(),
                look: *look,
                variant: p.head.variant.0,
                parts: wts_formats::optional_parts(&p.head.additional_parts.iter().map(|t| t.0).collect::<Vec<u64>>(), *flags & wts_formats::PREFAB_REDUCE_PARTS != 0),
                tints: Vec::new(),
                hide,
                body: Body::Static,
                instance: Instance { position: at.to_array(), basis: basis(rot.as_quat(), Vec3::ONE) },
            });
            stats.prefabs += 1;
            // Traffic signals: item flag bit 19 shows them (SCS modding wiki, prefab item).
            // The map item's profile wins; without one, each slot names its own.
            if flags & (1 << 19) != 0 {
                let own = p.semaphore_profile.to_string();
                let state_here = crate::map::nearest_state(&cities, dpos(node).x, dpos(node).z).to_string();
                for s in &desc.semaphores {
                    let base = if own.is_empty() { s.profile.as_str() } else { own.as_str() };
                    let resolved = defs.semaphore_variant(base, &state_here);
                    let profile = resolved.as_str();
                    let Some(sem) = defs.semaphore_pmd(profile, s.id, &state_here) else { continue };
                    // Crossing gates are drawn by `ots play --trains`, which animates them (wts-app/src/trains.rs).
                    if dynamic_gates() && profile.starts_with("crossing") {
                        continue;
                    }
                    wants.push(ModelWant { grey: 0, item: 0,
                        pmd: sem.to_string(),
                        look: 0,
                        variant: 0,
                        parts: Vec::new(),
                        tints: Vec::new(),
                        hide: Vec::new(), body: Body::Static,
                        instance: Instance { position: (at + rot * DVec3::from(Vec3::from(s.position).as_dvec3())).to_array(), basis: basis((rot * dquat(s.rotation)).as_quat(), Vec3::ONE) },
                    });
                    stats.semaphores += 1;
                }
            }
        }
    }
    clock.mark(&mut stage_ms, "prefabs");
    // Roadside and terrain vegetation (approximate scatter, see vegetation.rs).
    {
        wts_trace::zone!("world vegetation");
        let scattered = crate::vegetation::scatter_in(vfs, defs, map, region, plant_cap);
        if std::env::var_os("WTS_VERBOSE").is_some() {
            eprintln!("vegetation: {} plants placed, cap {plant_cap}", scattered.len());
        }
        for v in scattered {
            let rot = Quat::from_rotation_y(v.yaw);
            wants.push(ModelWant { grey: crate::vegetation::plant_grey(v.position[0], v.position[2]), item: 0,
                pmd: v.drawn_pmd().to_string(),
                look: 0,
                variant: 0,
                parts: Vec::new(),
                tints: Vec::new(),
                hide: Vec::new(), body: Body::Static,
                instance: Instance { position: v.position, basis: basis(rot, Vec3::splat(v.scale)) },
            });
            stats.vegetation += 1;
        }
    }
    clock.mark(&mut stage_ms, "vegetation");
    // Buildings, curves, signs and far models (see items.rs).
    let item_builds = {
        let it = crate::items::collect(vfs, jobs, sizes, defs, map, region, memo);
        wants.extend(it.wants);
        curve_coll = it.coll;
        missing.extend(it.missing);
        stats.drawn = it.counts;
        // Parked vehicles and models at hookups (see content.rs).
        wants.extend(crate::content::collect(vfs, defs, map, region, &wants, sizes).wants);
        it.builds
    };
    clock.mark(&mut stage_ms, "items");
    // Sidewalks, kerbs and shoulders along roads; prefab corners and their ground (see sidewalk.rs).
    let (sidewalk_builds, sidewalk_strips) = {
        let g = crate::sidewalk::collect(vfs, jobs, defs, ground, map, region);
        wants.extend(g.wants);
        missing.extend(g.missing);
        // Prefab node grounds come first in the list, so their numbers stay valid.
        let strips: HashMap<usize, crate::detail::Strip> = g.strips.into_iter().collect();
        let mut builds = g.builds;
        builds.append(&mut stand_in_builds);
        builds.append(&mut model_grounds);
        (builds, strips)
    };
    clock.mark(&mut stage_ms, "sidewalks");
    // Roads and terrain, one built mesh per item, built on the jobs.
    let template_paths: Vec<String> = roads
        .iter()
        .chain(&edge_roads)
        .filter_map(|(r, ..)| defs.road_looks.get(&r.road_look.to_string()))
        .flat_map(|u| u.get("template_right").into_iter().chain(u.get("template_left")).map(str::to_string))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let templates: HashMap<String, Option<Model>> = {
        wts_trace::zone!("world templates");
        template_paths.iter().cloned().zip(jobs.map(&template_paths, 1, &|p| Model::load(vfs, p).ok())).collect()
    };
    let skip_railings = std::env::var("WTS_SKIP").is_ok_and(|s| s.split(',').any(|k| k == "railing"));
    // Railing models of the roads' railing slots, with the look each definition names.
    let railing_tokens: Vec<String> = roads.iter().flat_map(|(r, ..)| r.railings.iter().flat_map(|p| [p.right.model, p.left.model])).filter(|t| t.0 != 0).map(|t| t.to_string()).collect::<HashSet<_>>().into_iter().collect();
    if std::env::var_os("WTS_ITEMS_DEBUG").is_some() {
        eprintln!("RAILINGS {:?} defs {}", railing_tokens, defs.railing_models.len());
    }
    let railings: HashMap<String, Option<(Model, u64)>> = railing_tokens
        .iter()
        .cloned()
        .zip(jobs.map(&railing_tokens, 1, &|t| {
            let u = defs.railing_models.get(t)?;
            Some((Model::load(vfs, u.get("model_desc")?).ok()?, u.get("look_name").map_or(0, |l| wts_formats::token(l.trim()))))
        }))
        .collect();
    clock.mark(&mut stage_ms, "templates");
    // Width of each road edge model (def `width`, else the model's reach along x), for the terrain start.
    // The reach is read over the pieces the road draws: the variant the edge is drawn with (`variant_15` on a road of
    // 10 m or more, else `variant_5`, as `sidewalk::road_edges` picks), not every variant of the model: `sidewalk_us.pmd`
    // holds the 2 m and the 4 m sidewalk side by side and reads 4.3 m over all of them (a03, 2026-12-07).
    let edge_widths: HashMap<u64, [f32; 2]> = {
        let mut toks = HashSet::new();
        for (r, ..) in &roads {
            toks.extend([r.right_edge_right, r.right_edge_left, r.left_edge_right, r.left_edge_left].into_iter().filter(|t| t.0 != 0));
        }
        toks.into_iter()
            .filter_map(|t| {
                Some((t.0, edge_width_pair(vfs, &ground.edges, &t.to_string())?))
            })
            .collect()
    };
    // Shown pieces of each road edge model, for the strip start (terrain-complete.md 3.2).
    let edge_pieces: HashMap<u64, [Vec<crate::terrain_rules::EdgePiece>; 2]> = {
        let mut toks = HashSet::new();
        for (r, ..) in &roads {
            toks.extend([r.right_edge_right, r.right_edge_left, r.left_edge_right, r.left_edge_left].into_iter().filter(|t| t.0 != 0));
        }
        toks.into_iter().filter_map(|t| Some((t.0, edge_piece_pair(vfs, &ground.edges, &t.to_string())?))).collect()
    };
    let road_builds: Vec<Option<((Built, Built, [f32; 2]), Built)>> = {
        wts_trace::zone!("world roads");
        jobs.map(&roads, 4, &|(r, a, b, data)| {
            let look = defs.road_looks.get(&r.road_look.to_string())?;
            let mut out = Built::new(MeshClass::Road, dpos(a));
            // The side terrain is its own mesh: it is stored another way than the road.
            let mut side_terrain = Built::new(MeshClass::Terrain, dpos(a));
            // Railings with vertex colour or more UV sets (walls, barriers) are their own mesh: the renderer
            // takes those streams for every vertex of a mesh or for none, and the road pieces have none.
            let mut rails = Built::new(MeshClass::Road, dpos(a));
            let length = f64::from(r.length).max(dpos(a).distance(dpos(b)));
            let offset = look.get("road_offset").and_then(|o| o.trim().parse::<f32>().ok()).unwrap_or(0.0);
            let right = look.get("template_right").and_then(|p| templates.get(p)).and_then(Option::as_ref);
            let left = look.get("template_left").and_then(|p| templates.get(p)).and_then(Option::as_ref);
            // Parts the road item switches on for each side on top of the variant's own: the rumble strips
            // `rmbl` and reflectors `refl_*` of a freeway. The item's `.data` payload lists them
            // (`right_additional_parts`, `left_additional_parts`; SCS modding wiki map format, as parsed by
            // `rw_scsmap`). The look's `add_parts_right[]` in `def/world/road_look*.sii` is only the menu
            // the item picks from: drawing the whole menu put every reflector kind on every road and rumble
            // strips on roads that have none. Collision parts are never drawn.
            // Overlay parts stay off (roads-complete O4; interim rule of road-template-parts 3: no overlay part is drawn).
            let add: [Vec<u64>; 2] = data.as_ref().map_or_else(Default::default, |d| [&d.right_additional_parts, &d.left_additional_parts].map(|v| shown_additional_parts(v.iter().map(|t| t.0), &wts_formats::token_text)));
            let unit = COPY_LENGTH * look.get("template_repeat").and_then(|s| s.trim().parse::<f32>().ok()).filter(|r| *r >= 1.0).unwrap_or(1.0);
            let mut half = [0.0f32; 2];
            // Where the templates' own surfaces end, decal strips left out: the ground starts there.
            let mut solid = [0.0f32; 2];
            // Inner edges of the two carriageways, for the ground between them (standin.rs).
            let mut inner = [f32::MAX; 2];
            // Ground stand-in pieces take the ground of their side (the other side's when theirs has none).
            let side_ground = data.as_ref().map_or([None, None], |d| [inner_ground(defs, &d.right.terrain), inner_ground(defs, &d.left.terrain)]);
            let is = |m: &str| is_stand_in(vfs, m);
            let stand = |i: usize| StandIn { is: &is, ground: side_ground[i].as_deref().or(side_ground[1 - i].as_deref()), only: true };
            // Hand-over (roads-complete R1.6, `road_rules::side_takes_handover`): the neighbour is the road ending at the start
            // node, its look builds geometry (here: the look is defined; the no-geometry look byte is not read), the template
            // model looks differ and the stored sample count S (R1.5, = the count of R1.3) exceeds n.
            let handover_look = |side: usize, own: u64| -> Option<u64> {
                let (prev_road_look, prev) = end_looks.get(&r.node0_uid)?;
                let flags = item_flags.get(&(r.node0_uid, r.node1_uid)).copied().unwrap_or(0);
                let repeat = (unit / COPY_LENGTH).round().max(1.0) as u32;
                let samples = crate::road_rules::sample_count(r.length, flags, false, true, repeat);
                let builds = defs.road_looks.contains_key(&prev_road_look.to_string());
                crate::road_rules::side_takes_handover(true, true, builds, prev[side], own, flags, samples).then_some(prev[side])
            };
            if let Some(t) = right {
                let list: Vec<(i16, u16, u64)> = data.as_ref().map_or_else(Vec::new, |d| d.right_variant_overrides.iter().map(|o| (o.position, o.count, o.variant.0)).collect());
                // Hand-over (R1.6): the road ending at the start node has another model look on this side.
                let copies = copy_count(length, unit) as u32;
                let handover = handover_look(0, r.right_template_look.0);
                let passes = variant_passes(&list, copies, r.right_template_variant.0, handover.is_some());
                for (sel, variant) in passes {
                    bend_template_sel(a, b, length, t, r.right_template_look.0, variant, &add[0], Side::Right, offset, stand(0), unit, sel.as_sel(), &mut side_terrain);
                    bend_template_recipe_sel(a, b, length, t, r.right_template_look.0, variant, &add[0], Side::Right, offset, stand(0), unit, memo, sel.as_sel(), &mut out);
                }
                if let Some(nl) = handover {
                    let sel = handover_pass();
                    bend_template_sel(a, b, length, t, nl, r.right_template_variant.0, &add[0], Side::Right, offset, stand(0), unit, sel.as_sel(), &mut side_terrain);
                    bend_template_recipe_sel(a, b, length, t, nl, r.right_template_variant.0, &add[0], Side::Right, offset, stand(0), unit, memo, sel.as_sel(), &mut out);
                }
                inner[0] = crate::standin::template_inner(t, r.right_template_variant.0, offset);
                let (own, across) = template_reach(t, r.right_template_variant.0, offset);
                half = [half[0].max(own), half[1].max(across)];
                let (own, across) = template_solid_reach(t, r.right_template_look.0, r.right_template_variant.0, offset, &|m| is_decal(vfs, m));
                solid = [solid[0].max(own), solid[1].max(across)];
            }
            if let Some(t) = left {
                let list: Vec<(i16, u16, u64)> = data.as_ref().map_or_else(Vec::new, |d| d.left_variant_overrides.iter().map(|o| (o.position, o.count, o.variant.0)).collect());
                // Hand-over (R1.6): the road ending at the start node has another model look on this side.
                let copies = copy_count(length, unit) as u32;
                let handover = handover_look(1, r.left_template_look.0);
                let passes = variant_passes(&list, copies, r.left_template_variant.0, handover.is_some());
                for (sel, variant) in passes {
                    bend_template_sel(a, b, length, t, r.left_template_look.0, variant, &add[1], Side::Left, offset, stand(1), unit, sel.as_sel(), &mut side_terrain);
                    bend_template_recipe_sel(a, b, length, t, r.left_template_look.0, variant, &add[1], Side::Left, offset, stand(1), unit, memo, sel.as_sel(), &mut out);
                }
                if let Some(nl) = handover {
                    let sel = handover_pass();
                    bend_template_sel(a, b, length, t, nl, r.left_template_variant.0, &add[1], Side::Left, offset, stand(1), unit, sel.as_sel(), &mut side_terrain);
                    bend_template_recipe_sel(a, b, length, t, nl, r.left_template_variant.0, &add[1], Side::Left, offset, stand(1), unit, memo, sel.as_sel(), &mut out);
                }
                inner[1] = crate::standin::template_inner(t, r.left_template_variant.0, offset);
                // Laid turned half round: its own side is the road's left.
                let (own, across) = template_reach(t, r.left_template_variant.0, offset);
                half = [half[0].max(across), half[1].max(own)];
                let (own, across) = template_solid_reach(t, r.left_template_look.0, r.left_template_variant.0, offset, &|m| is_decal(vfs, m));
                solid = [solid[0].max(across), solid[1].max(own)];
            }
            if let (Some(d), true) = (data.as_ref(), offset > 0.0 && inner.iter().all(|x| *x < f32::MAX)) {
                let centre = (d.center_material.0 != 0).then(|| crate::terrain::keyed(&[terrain_mat_tinted(defs, &d.center_material.to_string())], &[d.center_material_color]).swap_remove(0));
                if let Some(mat) = centre.or_else(|| side_ground[0].clone().or(side_ground[1].clone())) {
                    crate::standin::median_ground(a, b, length, inner, &mat, &mut side_terrain);
                }
            }
            if crate::legacy_road::is_legacy(look) {
                // An old look has no template model: its surface comes from the look's numbers (legacy_road.rs).
                // It goes with the side terrain, whose mesh holds plain triangles (the road mesh holds bent pieces).
                if let Some(mat) = defs.road_materials.get(&r.road_material.to_string()).and_then(|u| u.get("path")) {
                    half = crate::legacy_road::surface(a, b, length, look, mat, &mut side_terrain);
                    solid = half;
                }
            }
            if !skip_railings {
                for pair in &r.railings {
                    for (side, rail, h) in [(Side::Right, &pair.right, half[0]), (Side::Left, &pair.left, half[1])] {
                        let Some((model, look)) = railings.get(&rail.model.to_string()).and_then(Option::as_ref) else { continue };
                        if std::env::var_os("WTS_ITEMS_DEBUG").is_some() {
                            eprintln!("RAIL {} side {} offset {:.2} half {:.2} road_offset {:.2} at {:.0} {:.0}", rail.model, if side == Side::Left { 'L' } else { 'R' }, rail.offset.to_f64(), h, offset, dpos(a).x, dpos(a).z);
                        }
                        let layered = model.desc.materials.get(model.look_index(*look)).is_some_and(|ms| ms.iter().any(|m| is_layered(vfs, m))) && model.pieces.iter().any(|p| !(p.colors.is_empty() && p.uv1.is_empty() && p.uv2.is_empty()));
                        bend_railing(a, b, length, model, *look, side, offset + rail.offset.to_f64() as f32, memo, if layered { &mut rails } else { &mut out });
                    }
                }
            }
            if std::env::var_os("WTS_TERRAIN_DEBUG").is_some() {
                eprintln!("SIDE {} half right {:.2} left {:.2} road_offset {:.2} at {:.0} {:.0}", r.road_look, half[0], half[1], offset, dpos(a).x, dpos(a).z);
            }
            if let Some(d) = data {
                // Spec terrain-edges 1: the grid starts at the template's outer edge plus the width of that side's road edge model.
                // Terrain-complete 3.2 / 12b: start = half median + template outer edge + edge model extent (when the right template exists).
                let rng = |t: Option<&Model>, look: u64, variant: u64| t.map(|t| template_range(t, look, variant, &|m| is_decal(vfs, m)));
                let pieces = |t: u64| edge_pieces.get(&t).map(|p| p[usize::from(length >= 10.0)].as_slice());
                let ruled = strip_starts(offset, rng(right, r.right_template_look.0, r.right_template_variant.0), rng(left, r.left_template_look.0, r.left_template_variant.0), pieces(r.right_edge_right.0), pieces(r.left_edge_left.0), pieces(r.right_edge_left.0));
                let has = [right.is_some(), left.is_some()];
                let edge_tok = [if has[0] { r.right_edge_right } else { r.left_edge_left }, if has[1] { r.left_edge_right } else { r.right_edge_left }];
                let edge_w = edge_tok.map(|t| edge_widths.get(&t.0).map_or(0.0, |w| w[usize::from(length >= 10.0)]));
                for (side, rs, h, prof, coef) in [(Side::Right, &d.right, ruled.map_or((if solid[0] > 0.5 { solid[0] } else { half[0] }) + edge_w[0], |s| s[0]), r.right_profile, r.right_profile_coef), (Side::Left, &d.left, ruled.map_or((if solid[1] > 0.5 { solid[1] } else { half[1] }) + edge_w[1], |s| s[1]), r.left_profile, r.left_profile_coef)] {
                    let profile = terrain_profile(defs, &prof.to_string());
                    let before = road_ends.get(&a.uid).map(|e| e[usize::from(side == Side::Left)]).filter(|&(p, c)| p.0 != prof.0 || c != coef);
                    let before_profile = before.and_then(|(p, _)| terrain_profile(defs, &p.to_string()));
                    let from = before.map(|(_, c)| (before_profile.as_ref(), c));
                    let mats: Vec<String> = terrain_mats(defs, &rs.terrain.materials);
                    // Roads: per-corner quad mode is road_flags bit 17 (format-unknowns A.1); the noise levels stay on the item flags.
                    let flags = item_flags.get(&(r.node0_uid, r.node1_uid)).copied().unwrap_or(0);
                    let noise = terrain::SideNoise::road(flags, side == Side::Left);
                    terrain_strip(a, b, length, f64::from(h), rs.terrain_size.to_f64(), side, Section { profile: profile.as_ref(), coef, from }, &rs.terrain, &mats, r.road_flags & terrain::ROAD_PER_CORNER_MODE != 0, noise, None, true, &mut side_terrain);
                }
            }
            Some(((out, side_terrain, half), rails))
        })
    };
    // 15.1: the road, its side terrain and its rails are the road item's ground.
    let mut road_builds = road_builds;
    for (built, &uid) in road_builds.iter_mut().zip(&road_uids) {
        if let Some(((road, side, _), rails)) = built {
            road.item = uid;
            side.item = uid;
            rails.item = uid;
        }
    }
    let (road_builds, rail_builds): (Vec<Option<(Built, Built, [f32; 2])>>, Vec<Option<Built>>) = road_builds.into_iter().map(|x| x.map_or((None, None), |(r, rails)| (Some(r), Some(rails)))).unzip();
    clock.mark(&mut stage_ms, "roads");
    let mut road_index = RoadIndex::default();
    for (road, ((_, a, b, _), built)) in roads.iter().zip(&road_builds).enumerate() {
        if let Some((.., sides)) = built {
            let half = sides[0].max(sides[1]);
            let half = if half > 0.5 { f64::from(half) } else { 6.0 };
            road_index.add(a, b, dpos(a).distance(dpos(b)), half, road);
            road_index.add_sides(a, b, dpos(a).distance(dpos(b)), sides.map(|s| if half > 6.0 || s > 0.5 { f64::from(s).max(0.0) } else { 6.0 }));
        }
    }
    // A neighbor's road presses and uncovers this sector's ground too, with the same width
    // the neighbor gives it: without it the ground near the edge stood up to 1.2 m over the road.
    for (i, (r, a, b, _)) in edge_roads.iter().enumerate() {
        let Some(look) = defs.road_looks.get(&r.road_look.to_string()) else { continue };
        let offset = look.get("road_offset").and_then(|o| o.trim().parse::<f32>().ok()).unwrap_or(0.0);
        let mut half = 0.0f32;
        for (key, variant) in [("template_right", r.right_template_variant.0), ("template_left", r.left_template_variant.0)] {
            if let Some(t) = look.get(key).and_then(|p| templates.get(p)).and_then(Option::as_ref) {
                let (own, across) = template_reach(t, variant, offset);
                half = half.max(own).max(across);
            }
        }
        if crate::legacy_road::is_legacy(look) {
            if let Some(mat) = defs.road_materials.get(&r.road_material.to_string()).and_then(|u| u.get("path")) {
                let length = f64::from(r.length).max(dpos(a).distance(dpos(b)));
                let h = crate::legacy_road::surface(a, b, length, look, mat, &mut Built::new(MeshClass::Terrain, dpos(a)));
                half = h[0].max(h[1]);
            }
        }
        let half = if half > 0.5 { f64::from(half) } else { 6.0 };
        road_index.add(a, b, dpos(a).distance(dpos(b)), half, roads.len() + i);
    }
    // A road's side ground does not lie as a lid over another road (see `RoadIndex::uncover`).
    let mut road_builds = road_builds;
    for (road, built) in road_builds.iter_mut().enumerate() {
        if let Some((_, side, _)) = built {
            road_index.uncover(side, road);
        }
    }
    let terrain_builds: Vec<Built> = {
        wts_trace::zone!("world terrain");
        let mut v = jobs.map(&terrains, 4, &|(t, a, b)| {
            let mut out = Built::new(MeshClass::Terrain, dpos(a));
            let length = f64::from(t.length).max(dpos(a).distance(dpos(b)));
            for (side, ts, q) in [(Side::Right, &t.right, &t.right_terrain), (Side::Left, &t.left, &t.left_terrain)] {
                let profile = terrain_profile(defs, &ts.profile.to_string());
                let mats: Vec<String> = terrain_mats(defs, &q.materials);
                let flags = item_flags.get(&(t.node0_uid, t.node1_uid)).copied().unwrap_or(0);
                let per_corner = flags & terrain::PER_CORNER_MODE != 0;
                let noise = terrain::SideNoise::terrain(flags, side == Side::Left);
                let before = (ts.previous_profile.0 != 0 && (ts.previous_profile.0 != ts.profile.0 || ts.previous_profile_coef != ts.profile_coef)).then(|| terrain_profile(defs, &ts.previous_profile.to_string()));
                let from = before.as_ref().map(|p| (p.as_ref(), ts.previous_profile_coef));
                terrain_strip(a, b, length, 0.0, ts.terrain_size.to_f64(), side, Section { profile: profile.as_ref(), coef: ts.profile_coef, from }, q, &mats, per_corner, noise, terrain::terrain_rows(flags, length), false, &mut out);
            }
            out
        });
        v.extend(jobs.map(&patches, 8, &|(p, n)| {
            let mut out = Built::new(MeshClass::Patch, dpos(n));
            let mats: Vec<String> = terrain_mats(defs, &p.terrain.materials);
            let mats = terrain::keyed(&mats, &p.terrain.colors);
            patch(p, n, &mats, &mut out);
            out
        }));
        // Roads win over the ground of terrain items and patches (see `RoadIndex::press`).
        for mesh in &mut v {
            road_index.press(mesh);
            road_index.uncover(mesh, usize::MAX);
        }
        v
    };
    clock.mark(&mut stage_ms, "terrain");
    // Grass tufts and small bushes on the ground (see detail.rs): stills only.
    // Each ground mesh with where its item lets detail plants grow (see `detail::Strip`).
    // A road's strip is measured from the edge of its surface on each side.
    let road_edges: Vec<[f64; 2]> = roads.iter().map(|(r, ..)| crate::vegetation::road_half(defs, r, &mut |path, variant, offset| Some(template_reach(templates.get(path)?.as_ref()?, variant, offset))).unwrap_or([crate::vegetation::ROAD_HALF_WIDTH; 2])).collect();
    let (road_strips, terrain_strips) = crate::detail::strips(defs, &roads, &terrains, &road_edges);
    let ground = || {
        let roads = road_builds.iter().zip(&road_strips).filter_map(|(b, s)| Some((&b.as_ref()?.1, s.as_ref())));
        roads.chain(terrain_builds.iter().zip(&terrain_strips).map(|(b, s)| (b, Some(s)))).chain(sidewalk_builds.iter().enumerate().map(|(i, b)| (b, sidewalk_strips.get(&i))))
    };
    let detail_build = region.circle().map(|area| {
        wts_trace::zone!("world detail vegetation");
        let detail = crate::detail::DetailDefs::load(vfs);
        let (mesh, plants) = crate::detail::scatter(vfs, &detail, ground(), &road_index, area);
        if std::env::var_os("WTS_PROBE_DETAIL").is_some() {
            eprintln!("detail: {} textures with plants, {} m around {:.0} {:.0}, {plants} plants", detail.len(), detail.reach(), area.center[0], area.center[2]);
            for (k, b) in &mesh.batches { eprintln!("detail batch {k}: {} sprites", b.idx.len() / 6); }
        }
        stats.vegetation += plants;
        mesh
    });
    // A streamed sector keeps the list of its plants; the app draws the ones near the camera.
    let detail = match region {
        Region::Sector { x0, z0 } => {
            wts_trace::zone!("world detail vegetation");
            let defs = crate::detail::DetailDefs::load(vfs);
            crate::detail::sector_plants(vfs, &defs, ground(), &road_index, DVec3::new(x0, 0.0, z0), &|w| region.holds(w.to_array()))
        }
        _ => Default::default(),
    };
    clock.mark(&mut stage_ms, "detail");
    stats.stage_ms = stage_ms;
    stats.roads = road_builds.iter().flatten().count();
    stats.terrain_strips = terrains.len();
    stats.patches = patches.len();
    for (r, ..) in &roads {
        if !defs.road_looks.contains_key(&r.road_look.to_string()) {
            missing.insert(format!("road look {}", r.road_look));
        }
    }
    // Cook the built meshes (LODs, meshlets) on the jobs.
    // Fault finding: `WTS_SKIP=road,roadside,terrain,items,sidewalk,detail` leaves those built meshes out.
    let skip = std::env::var("WTS_SKIP").unwrap_or_default();
    let keep = |name: &str| !skip.split(',').any(|s| s == name);
    let builds: Vec<Built> = road_builds
        .into_iter()
        .flatten()
        .flat_map(|(r, t, _)| [(r, "road"), (t, "roadside")])
        .chain(rail_builds.into_iter().flatten().map(|b| (b, "road")))
        .chain(terrain_builds.into_iter().map(|b| (b, "terrain")))
        .chain(item_builds.into_iter().map(|b| (b, "items")))
        .chain(sidewalk_builds.into_iter().map(|b| (b, "sidewalk")))
        .chain(detail_build.into_iter().map(|b| (b, "detail")))
        .filter(|(b, name)| !b.is_empty() && keep(name))
        .map(|(b, _)| b)
        .collect();
    let mut builds = builds;
    // Vertex colour and UV sets 1 and 2 stay only with materials that draw a second layer from them.
    let mut plain: Vec<Built> = Vec::new();
    for b in &mut builds {
        if let Some(bent) = b.bent.split_plain(&|m| layer_streams(vfs, m), memo) {
            plain.push(Built { class: b.class, anchor: b.anchor, batches: BTreeMap::new(), bent, item: b.item });
        }
    }
    builds.extend(plain);
    Gathered { wants, builds, stats, missing, detail, curve_coll }
}

/// Builds the scene for `area` from loaded sectors.
pub fn build(vfs: &Vfs, jobs: &Jobs, cache: &Cache, defs: &WorldDefs, map: &Loaded, area: Area) -> Scene {
    build_with_plant_cap(vfs, jobs, cache, defs, map, area, crate::vegetation::MAX_PLACEMENTS)
}

/// [`build`] with its own limit on scattered plants (`build` stops at
/// [`MAX_PLACEMENTS`](crate::vegetation::MAX_PLACEMENTS), which a dense area reaches).
pub fn build_with_plant_cap(vfs: &Vfs, jobs: &Jobs, cache: &Cache, defs: &WorldDefs, map: &Loaded, area: Area, plant_cap: usize) -> Scene {
    wts_trace::zone!("world build");
    let ground = crate::sidewalk::GroundDefs::load(vfs);
    let Gathered { wants, builds, stats, mut missing, .. } = gather(vfs, jobs, defs, &ground, map, area.into(), &|p| cache.model(vfs, p).map(|m| (m.mesh.min, m.mesh.max)), plant_cap, &PieceMemo::default());
    let mut scene = Scene { stats, ..Default::default() };
    // Every model once, cooked or read from the cache, in parallel.
    let paths: Vec<String> = wants.iter().map(|w| w.pmd.clone()).collect::<HashSet<_>>().into_iter().collect();
    let models: HashMap<String, Option<Arc<CookedModel>>> = {
        wts_trace::zone!("world models");
        paths.iter().cloned().zip(jobs.map(&paths, 1, &|p| cache.model(vfs, p))).collect()
    };
    let mut mesh_ids: HashMap<String, u32> = HashMap::new();
    let mut mat_ids: HashMap<String, u32> = HashMap::new();
    for w in &wants {
        let Some(Some(m)) = models.get(&w.pmd) else {
            missing.insert(format!("model {}", w.pmd));
            continue;
        };
        let mesh = *mesh_ids.entry(w.pmd.clone()).or_insert_with(|| {
            scene.meshes.push(m.mesh.clone());
            scene.meshes.len() as u32 - 1
        });
        let instance = scene.instances.len() as u32;
        scene.instances.push(w.instance);
        scene.instance_items.push(w.item);
        let (look, variant) = (m.look_index(w.look), m.variant_index(w.variant));
        let extra: HashSet<usize> = w.parts.iter().filter_map(|t| m.part_names.iter().position(|p| p == t)).collect();
        // Debug (env WTS_MODEL_DEBUG=<path substring>): parts of a model, which are shown, and their materials.
        if std::env::var("WTS_MODEL_DEBUG").is_ok_and(|k| w.pmd.contains(&k)) {
            println!("model {} variant {} look {} wants parts {:?}", w.pmd, variant, look, w.parts);
            for (pi, name) in m.part_names.iter().enumerate() {
                let mats: Vec<String> = m.mesh.submeshes.iter().filter(|s| s.part as usize == pi).filter_map(|s| m.materials.get(look).and_then(|r| r.get(s.material as usize))).map(|x| format!("{x:?}")).collect();
                println!("  part {pi} {name:?} shown {} extra {} mats {}", m.shows(variant, pi), extra.contains(&pi), mats.join(" "));
            }
        }
        for (si, s) in m.mesh.submeshes.iter().enumerate() {
            let part = s.part as usize;
            if !((w.variant != ONLY_PARTS && m.shows(variant, part)) || extra.contains(&part)) {
                continue;
            }
            if w.hide.contains(&s.material) {
                continue;
            }
            let Some(mat) = m.materials.get(look).and_then(|r| r.get(s.material as usize)) else { continue };
            let material = scene.material(&mut mat_ids, &tinted(mat, m.part_names.get(part).copied().unwrap_or(0), &w.tints));
            scene.draws.push(Draw { mesh, submesh: si as u32, instance, material });
        }
        scene.stats.models += 1;
    }
    scene.stats.models -= scene.stats.prefabs.min(scene.stats.models);
    let cooked: Vec<(CookedMesh, Vec<String>)> = {
        wts_trace::zone!("world cook built");
        jobs.map(&builds, 1, &|b| b.cook())
    };
    scene.first_generated_mesh = scene.meshes.len() as u32;
    for (b, (mesh, names)) in builds.iter().zip(cooked) {
        let instance = scene.instances.len() as u32;
        scene.instances.push(Instance { position: b.anchor.to_array(), basis: IDENTITY });
        scene.instance_items.push(b.item);
        let mesh_id = scene.meshes.len() as u32;
        for (si, s) in mesh.submeshes.iter().enumerate() {
            let material = scene.material(&mut mat_ids, &names[s.material as usize]);
            scene.draws.push(Draw { mesh: mesh_id, submesh: si as u32, instance, material });
        }
        scene.meshes.push(Arc::new(mesh));
        scene.generated_classes.push(b.class);
    }
    let mut missing: Vec<String> = missing.into_iter().collect();
    missing.sort();
    scene.stats.missing = missing;
    scene
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_formats::model::Piece;

    /// The inner-edge ground of a grid painted per vertex (rows of `size_x + 1` values) is read from each row's
    /// first value, not with the per-cell stride, which walks diagonally into the outer columns.
    #[test]
    fn inner_ground_reads_the_first_column_of_a_vertex_grid() {
        use wts_formats::map::common::{QuadInfo, QuadMaterial};
        let defs = WorldDefs::default();
        // 2 x 3 cells, 3 x 4 vertices: the road-side column carries colour 1 (red), the rest colour 0 (white).
        let quads: Vec<u32> = (0..12).map(|i| if i % 3 == 0 { 0x1000 } else { 0 }).collect();
        let q = QuadInfo { materials: vec![QuadMaterial::default()], colors: vec![0x00ff_ffff, 0x0000_00ff], size_x: 2, size_y: 3, quads, ..Default::default() };
        let got = inner_ground(&defs, &q).unwrap();
        assert!(got.ends_with("#ff0000"), "{got}");
        // One value per cell: rows of `size_x`.
        let cells: Vec<u32> = (0..6).map(|i| if i % 2 == 0 { 0x1000 } else { 0 }).collect();
        let q = QuadInfo { quads: cells, ..q };
        assert!(inner_ground(&defs, &q).unwrap().ends_with("#ff0000"));
    }

    #[test]
    fn a_colour_variant_tints_the_parts_its_patterns_name() {
        let tints = vec![("*_c1".to_string(), [215, 97, 97]), ("new_tank".to_string(), [255, 255, 255]), ("old*".to_string(), [1, 2, 3])];
        let part = wts_formats::token;
        assert_eq!(tinted("/a.mat", part("part2_c1"), &tints), "/a.mat#d76161");
        assert_eq!(tinted("/a.mat", part("part2_c2"), &tints), "/a.mat");
        // White leaves the material as it is, so it shares the untinted draw.
        assert_eq!(tinted("/a.mat", part("new_tank"), &tints), "/a.mat");
        assert_eq!(tinted("/a.mat", part("old_pipes"), &tints), "/a.mat#010203");
        assert_eq!(tinted("/a.mat", part("part2_c1"), &[]), "/a.mat");
    }

    #[test]
    fn asymmetric_template_reaches_each_side_separately() {
        // A whole-road template: 7 m right of the centre line, 3.5 m left.
        let piece = Piece { positions: vec![[-3.5, 0.0, 0.0], [7.0, 0.0, 0.0], [0.0, 0.0, -10.0]], ..Default::default() };
        let m = Model { pieces: vec![piece], ..Default::default() };
        assert_eq!(template_reach(&m, 0, 0.0), (7.0, 3.5));
        assert_eq!(template_reach(&m, 0, 1.0), (8.0, 2.5));
    }

    /// Roads-complete O4 interim (road-template-parts 3): overlay-named parts are never added; collision and others as before.
    #[test]
    fn overlay_parts_are_dropped() {
        for n in ["_a", "_z", "_a0", "_aa0", "_bb3", "_cc", "_d9", "_f1", "_n2"] {
            assert!(is_overlay_part(n), "{n}");
        }
        for n in ["rmbl", "refl_a", "vis", "_", "_abc", "coll"] {
            assert!(!is_overlay_part(n), "{n}");
        }
        let name = |t: u64| ["rmbl", "_a0", "coll_x", "refl_y"][t as usize].to_string();
        assert_eq!(shown_additional_parts(0..4, &name), vec![0, 3]);
    }

    /// Roads-complete R4.4, R5.7: base pass skips the covered copies, one pass per accepted entry with its own variant;
    /// Roads-complete R4.4, R5.6: the edge passes use the same clamp, drop and overlap rules; the base pass skips the covered copies.
    /// Roads-complete R1.6: with a hand-over the base pass leaves copy 0 to the hand-over pass and a position-0 variant
    /// override is dropped; the hand-over pass covers copy 0 only.
    #[test]
    fn handover_follows_r1_6() {
        let p = variant_passes(&[(0, 2, 9), (3, 1, 8)], 5, 7, true);
        let covered: Vec<Vec<u32>> = p.iter().map(|(s, _)| (0..5).filter(|k| s.as_sel().has(*k)).collect()).collect();
        assert_eq!(covered, vec![vec![1, 2, 4], vec![3]]);
        assert_eq!((0..5).filter(|k| handover_pass().as_sel().has(*k)).collect::<Vec<_>>(), vec![0]);
    }

    #[test]
    fn edge_passes_follow_r4_4_and_r5_6() {
        let p = edge_passes(&[], 5);
        assert!(p.len() == 1 && p[0].1.is_none() && (0..5).all(|k| p[0].0.as_sel().has(k)));
        let p = edge_passes(&[(1, 2), (2, 2), (-1, 2), (0, 0)], 5);
        let covered: Vec<Vec<u32>> = p.iter().map(|(s, _)| (0..5).filter(|k| s.as_sel().has(*k)).collect()).collect();
        assert_eq!(covered, vec![vec![3, 4], vec![1, 2], vec![0]]);
        assert_eq!(p.iter().map(|x| x.1).collect::<Vec<_>>(), vec![None, Some(0), Some(2)]);
    }

    /// an entry overlapping an accepted one is dropped (first wins), a negative position clamps, a range clips to N.
    #[test]
    fn variant_passes_follow_r4_4_and_r5_7() {
        let p = variant_passes(&[], 5, 7, false);
        assert_eq!(p.len(), 1);
        assert!((0..5).all(|k| p[0].0.as_sel().has(k)) && p[0].1 == 7);
        let p = variant_passes(&[(1, 2, 20), (2, 2, 30), (-1, 2, 40), (4, 9, 50), (0, 0, 60)], 5, 7, false);
        // (2,2) overlaps (1,2): dropped. (-1,2) -> position 0, count 1. (4,9) clips to copy 4. (0,0) dropped.
        let covered: Vec<Vec<u32>> = p.iter().map(|(s, _)| (0..5).filter(|k| s.as_sel().has(*k)).collect()).collect();
        assert_eq!(covered, vec![vec![3], vec![1, 2], vec![0], vec![4]]);
        assert_eq!(p.iter().map(|x| x.1).collect::<Vec<_>>(), vec![7, 20, 40, 50]);
    }

    /// Terrain-complete 3.2 / 12b: us_tmpl12 + `sh` right 8.0 + 1.0 = 9.0, left without a left template |-5.5| + 1.0 = 6.5;
    /// divided look us_tmpl2343: half median 2.25 + 16.7 + 1.0 = 19.95 right, 2.25 + 12.2 + 1.0 = 15.45 left.
    #[test]
    fn strip_start_follows_the_template_and_half_median() {
        use crate::terrain_rules::{EdgePiece, TemplateRange};
        let sh = [EdgePiece { min_x: 0.0, max_x: 1.0, decal: false }];
        let t12 = TemplateRange { min_x: -5.5, max_x: 8.0 };
        let s = strip_starts(0.0, Some(t12), None, Some(&sh), Some(&sh), Some(&sh)).unwrap();
        assert!((s[0] - 9.0).abs() < 1e-5 && (s[1] - 6.5).abs() < 1e-5, "{s:?}");
        let r = TemplateRange { min_x: -1.0, max_x: 16.7 };
        let l = TemplateRange { min_x: -1.0, max_x: 12.2 };
        let s = strip_starts(2.25, Some(r), Some(l), Some(&sh), Some(&sh), None).unwrap();
        assert!((s[0] - 19.95).abs() < 1e-4 && (s[1] - 15.45).abs() < 1e-4, "{s:?}");
        assert!(strip_starts(0.0, None, None, None, None, None).is_none());
    }

    /// Terrain-complete 5.1, 5.2, 5.4: a flat 2 x 2 grid. Interior row up for the right side (flag 0), first and last row take
    /// the frame's up, a stored normal wins.
    #[test]
    fn grid_normals_follow_the_spec() {
        let o = DVec3::ZERO;
        let id = [1.0, 0.0, 0.0, 0.0];
        // Rows run toward -Z, columns toward +X (a right side), three rows of three columns.
        let pts: Vec<DVec3> = (0..3).flat_map(|r| (0..3).map(move |c| DVec3::new(c as f64, 0.0, -(r as f64)))).collect();
        let n = grid_normals(&pts, o, id, id, 2, 2, 0, &[]);
        assert!(n.iter().all(|v| v.distance(DVec3::Y) < 1e-6), "{n:?}");
        // The left side runs the columns the other way: flag 1 keeps the normal up.
        let left: Vec<DVec3> = pts.iter().map(|p| DVec3::new(-p.x, p.y, p.z)).collect();
        assert!(grid_normals(&left, o, id, id, 2, 2, 1, &[]).iter().all(|v| v.distance(DVec3::Y) < 1e-6));
        // Stored normal at row 1, column 2: key = row | column << 16.
        let n = grid_normals(&pts, o, id, id, 2, 2, 0, &[(1 | 2 << 16, [1.0, 0.0, 0.0])]);
        assert_eq!(n[1 * 3 + 2], DVec3::X);
        // First row with a frame rolled 10 degrees about x: (0, cos, sin) 0.985, 0.174 (5.2 example).
        let q = glam::Quat::from_rotation_x(10f32.to_radians());
        let n = grid_normals(&pts, o, [q.w, q.x, q.y, q.z], id, 2, 2, 0, &[]);
        assert!(n[1].distance(DVec3::new(0.0, 0.985, 0.174)) < 1e-3 || n[1].distance(DVec3::new(0.0, 0.985, -0.174)) < 1e-3, "{:?}", n[1]);
    }

    /// Terrain-complete 6.3: alpha is 255 where the corner's flag bit is set (k0 bit 9, k1 bit 11, k2 bit 8, k3 bit 10).
    #[test]
    fn corner_alpha_follows_the_flag_bits() {
        let mut col = [[0u8; 4]; 4];
        // Strip order (0,0), (0,1), (1,0), (1,1) = k0, k2, k1, k3. Bits 9 (k0) and 10 (k3) set.
        corner_alphas(0x600, &mut col);
        assert_eq!(col.map(|c| c[3]), [255, 0, 0, 255]);
        corner_alphas(0x800, &mut col);
        assert_eq!(col.map(|c| c[3]), [0, 0, 255, 0]);
    }
}

/// Whether crossing gate models are left out of the sectors because the caller draws them (`ots play --trains`).
pub fn set_dynamic_gates(on: bool) {
    DYNAMIC_GATES.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn dynamic_gates() -> bool {
    DYNAMIC_GATES.load(std::sync::atomic::Ordering::Relaxed)
}

static DYNAMIC_GATES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
