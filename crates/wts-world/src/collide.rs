//! Static obstacles of one sector: what a truck cannot drive through.
//!
//! Built from a [`SectorPackage`] on a job, kept on disk next to the sector
//! cache (`collide/*.wcol`, same key as the sector plus [`VERSION`]), and
//! queried by `wts-drive`'s contact step. The ground itself (roads, terrain,
//! kerbs) is not in here: the wheels feel it through `wts-drive`'s ray casts.
//!
//! Where the shapes come from, by kind ([`Kind`]):
//! - `Real`: the model ships a `.pmc` (`wts_formats::collision`). Its boxes,
//!   cylinders, spheres and convex pieces are turned into triangles. The
//!   variant is the one whose visible parts match what the sector draws.
//! - `Coll`: the model's `.pmg` has parts named `coll*` (5,035 of 6,151 prefab
//!   models). Their triangles, never drawn, are the item's trimesh as
//!   authored, placed like the picture (`wts_formats::model::collision_mesh`;
//!   spec item-collision-and-curves section 9). A model can have this and `Real`.
//! - `Visible`: the model ships no `.pmc`. No public source says how the game
//!   keeps a truck out of such a model (most buildings, barriers, parked cars
//!   and prefabs are in this state), so the walls of the visible model stand
//!   in: its triangles steeper than [`WALL_COS`], at the coarsest level of
//!   detail within [`LOD_ERROR`] of the full model.
//! - `Bent`: meshes the world build bends along curves (curve items such as
//!   fences, walls and rails, and road templates). Same rule, plus a minimum
//!   height so kerb faces stay out.
//! - Nothing: plants, decals, far scenery and water ([`SKIP_WORDS`]), terrain,
//!   sidewalks.
//!
//! Layout: every distinct shape is stored once in its model's frame with a
//! bounding-volume tree over its triangles; a placed copy is a transform and a
//! box. A 64 by 64 grid over the sector lists the copies touching each cell.
//! A query is a box in sector coordinates and visits triangles; it never
//! allocates.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Quat, Vec3};
use wts_cook::blob::MeshView;
use wts_cook::{CookedMesh, Decoder, Store, Submesh, Vertex};
use wts_formats::collision::{self, Collision, Form};
use wts_formats::vfs::Vfs;
use wts_stream::SectorId;

use crate::build::MeshClass;
use crate::sector::{SectorBuilder, SectorPackage};

/// Changes when the build rules or the file layout change.
pub const VERSION: u32 = 15;
/// Off: the game gives no shape to anything without a `.pmc`; our visible-wall stand-in is not built.
const WALLS_FROM_VISIBLE: bool = false;
const MAGIC: u32 = u32::from_le_bytes(*b"WCOL");

/// A visible triangle is a wall when its normal is further than this from
/// vertical (cosine; 0.7 is about 45 degrees).
pub const WALL_COS: f32 = 0.7;
/// Bent meshes: walls lower than this are left out (kerb faces), metres.
pub const BENT_MIN_HEIGHT: f32 = 0.25;
/// The coarsest level of detail used may be this far from the full model, metres.
pub const LOD_ERROR: f32 = 0.1;
/// Models with one of these in their path have no obstacle shape.
pub const SKIP_WORDS: [&str; 6] = ["/vegetation/", "/decal", "/panorama/", "/water/", "/far_", "/sky"];

/// Cells along one side of the sector grid.
pub const GRID: usize = 64;
const SECTOR: f32 = 4000.0;
const CELL: f32 = SECTOR / GRID as f32;
const LEAF: usize = 4;

/// Where a shape came from.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// The game's own collision file.
    Real = 0,
    /// Walls of the visible model.
    Visible = 1,
    /// Walls of a mesh bent along a curve.
    Bent = 2,
    /// The model's `coll` part, as authored (prefabs, buildings, map models).
    Coll = 3,
    /// A `coll` piece of substance `invis` (spec item-collision-and-curves 10.1): it stops the body, never a wheel.
    CollInvis = 4,
}

/// A node of a shape's tree. `count > 0`: a leaf holding triangles
/// `first..first + count`. Otherwise its two children are nodes `first` and
/// `first + 1`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct Node {
    pub min: [f32; 3],
    pub first: u32,
    pub max: [f32; 3],
    pub count: u32,
}

/// One placed copy of a shape.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct Placed {
    /// Translation from the sector origin.
    pub local: [f32; 3],
    /// Root node of the shape.
    pub root: u32,
    /// Columns of rotation times scale, and of its inverse.
    pub basis: [[f32; 3]; 3],
    pub inverse: [[f32; 3]; 3],
    /// Box in sector coordinates.
    pub min: [f32; 3],
    pub kind: u32,
    pub max: [f32; 3],
    /// The road or prefab map item this copy is part of: 1 + its index in the sector's item list, 0 for none
    /// (gps-complete.md 15.1).
    pub item: u32,
}

/// Counts for reports.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    /// Placed copies and their triangles (a shared shape counted per copy), by [`Kind`].
    pub placed: [u32; 5],
    pub triangles: [u64; 5],
    /// Model instances left out on purpose (plants, decals, far scenery).
    pub skipped: u32,
    /// Model instances with nothing to collide with (no walls found, model not in the store).
    pub empty: u32,
    /// Read from the disk cache instead of built.
    pub cached: bool,
    /// Wall time of the build or of the cache read, milliseconds.
    pub ms: f32,
}

/// The obstacles of one sector.
#[derive(Debug, Clone, Default)]
pub struct SectorCollide {
    pub id: SectorId,
    /// The sector's minimum corner at height 0, world frame.
    pub origin: [f64; 3],
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    nodes: Vec<Node>,
    placed: Vec<Placed>,
    cell_start: Vec<u32>,
    cell_items: Vec<u32>,
    /// Map item uids, [`Placed::item`] counts into (1-based).
    items: Vec<u64>,
    pub stats: Stats,
}

fn cell_of(v: f32) -> usize {
    ((v / CELL).floor().max(0.0) as usize).min(GRID - 1)
}

fn mat(m: &[[f32; 3]; 3]) -> Mat3 {
    Mat3::from_cols_array_2d(m)
}

impl SectorCollide {
    /// Bytes held in memory (and, nearly, on disk).
    pub fn bytes(&self) -> usize {
        use std::mem::size_of_val as s;
        s(&self.vertices[..]) + s(&self.triangles[..]) + s(&self.nodes[..]) + s(&self.placed[..]) + s(&self.cell_start[..]) + s(&self.cell_items[..])
    }

    pub fn placed(&self) -> &[Placed] {
        &self.placed
    }

    /// Distinct triangles stored (shared shapes counted once).
    pub fn stored_triangles(&self) -> usize {
        self.triangles.len()
    }

    /// Calls `f` with the kind and the corners (sector coordinates) of every
    /// triangle whose box touches the box `lo..hi`. No allocation.
    pub fn query(&self, lo: Vec3, hi: Vec3, f: &mut dyn FnMut(Kind, [Vec3; 3])) {
        self.query_copies(lo, hi, &mut |_, kind, t| f(kind, t));
    }

    /// [`Self::query`] that also names the placed copy each triangle belongs to: its index in [`Self::placed`]. All
    /// triangles of one copy come in one run. The chase camera keeps the farthest hit copy (chase-camera.md 6.3) and
    /// skips [`Kind::CollInvis`] (group 3, body only: item-collision-and-curves 10.1). No allocation.
    pub fn query_copies(&self, lo: Vec3, hi: Vec3, f: &mut dyn FnMut(u32, Kind, [Vec3; 3])) {
        if self.placed.is_empty() || hi.x < -SECTOR || hi.z < -SECTOR || lo.x > 2.0 * SECTOR || lo.z > 2.0 * SECTOR {
            return;
        }
        let (cx0, cx1, cz0, cz1) = (cell_of(lo.x), cell_of(hi.x), cell_of(lo.z), cell_of(hi.z));
        for cz in cz0..=cz1 {
            for cx in cx0..=cx1 {
                let c = cz * GRID + cx;
                for &i in &self.cell_items[self.cell_start[c] as usize..self.cell_start[c + 1] as usize] {
                    let p = &self.placed[i as usize];
                    let (pmin, pmax) = (Vec3::from(p.min), Vec3::from(p.max));
                    if pmin.cmpgt(hi).any() || pmax.cmplt(lo).any() {
                        continue;
                    }
                    // A copy in several cells is visited from one of them only.
                    if cx != cell_of(p.min[0]).max(cx0) || cz != cell_of(p.min[2]).max(cz0) {
                        continue;
                    }
                    self.query_placed(p, lo, hi, &mut |kind, t| f(i, kind, t));
                }
            }
        }
    }

    fn query_placed(&self, p: &Placed, lo: Vec3, hi: Vec3, f: &mut dyn FnMut(Kind, [Vec3; 3])) {
        let (basis, inverse, local) = (mat(&p.basis), mat(&p.inverse), Vec3::from(p.local));
        // The query box in the shape's frame.
        let (mut qlo, mut qhi) = (Vec3::MAX, Vec3::MIN);
        for k in 0..8 {
            let corner = Vec3::new(if k & 1 == 0 { lo.x } else { hi.x }, if k & 2 == 0 { lo.y } else { hi.y }, if k & 4 == 0 { lo.z } else { hi.z });
            let q = inverse * (corner - local);
            qlo = qlo.min(q);
            qhi = qhi.max(q);
        }
        let kind = match p.kind {
            0 => Kind::Real,
            1 => Kind::Visible,
            2 => Kind::Bent,
            3 => Kind::Coll,
            _ => Kind::CollInvis,
        };
        let mut stack = [0u32; 64];
        let mut top = 1;
        stack[0] = p.root;
        while top > 0 {
            top -= 1;
            let n = &self.nodes[stack[top] as usize];
            if Vec3::from(n.min).cmpgt(qhi).any() || Vec3::from(n.max).cmplt(qlo).any() {
                continue;
            }
            if n.count == 0 {
                if top + 2 <= stack.len() {
                    stack[top] = n.first;
                    stack[top + 1] = n.first + 1;
                    top += 2;
                }
                continue;
            }
            for t in &self.triangles[n.first as usize..(n.first + n.count) as usize] {
                let tri = t.map(|i| local + basis * Vec3::from(self.vertices[i as usize]));
                let (tlo, thi) = (tri[0].min(tri[1]).min(tri[2]), tri[0].max(tri[1]).max(tri[2]));
                if tlo.cmpgt(hi).any() || thi.cmplt(lo).any() {
                    continue;
                }
                f(kind, tri);
            }
        }
    }

    /// The nearest wheel ground of this sector's `coll` parts along a ray given in world `f64`, at most `max`
    /// away: (distance, unit normal facing back along the ray, uid of its road or prefab map item or 0). Triangles are hit from either side; `invis`
    /// pieces are not wheel ground (spec item-collision-and-curves 10.1, 10.2). No allocation.
    pub fn cast_ground(&self, from: [f64; 3], dir: [f32; 3], max: f32) -> Option<(f32, [f32; 3], u64)> {
        let o = Vec3::from([0, 1, 2].map(|k| (from[k] - self.origin[k]) as f32));
        let d = Vec3::from(dir);
        let end = o + d * max;
        let mut best: Option<(f32, [f32; 3], u32)> = None;
        self.query_copies(o.min(end), o.max(end), &mut |copy, kind, [a, b, c]| {
            if kind != Kind::Coll {
                return;
            }
            // Moller-Trumbore, either winding.
            let (e1, e2) = (b - a, c - a);
            let p = d.cross(e2);
            let det = e1.dot(p);
            if det.abs() < 1e-9 {
                return;
            }
            let inv = 1.0 / det;
            let s = o - a;
            let u = s.dot(p) * inv;
            if !(0.0..=1.0).contains(&u) {
                return;
            }
            let q = s.cross(e1);
            let v = d.dot(q) * inv;
            if v < 0.0 || u + v > 1.0 {
                return;
            }
            let t = e2.dot(q) * inv;
            if t < 0.0 || t > best.map_or(max, |b| b.0) {
                return;
            }
            let n = e1.cross(e2).normalize_or_zero();
            let n = if n.dot(d) > 0.0 { -n } else { n };
            best = Some((t, n.to_array(), self.placed[copy as usize].item));
        });
        best.map(|(t, n, slot)| (t, n, slot.checked_sub(1).map_or(0, |i| self.items[i as usize])))
    }

    /// Obstacles from plain triangles in sector coordinates (test pads).
    pub fn from_triangles(id: SectorId, origin: [f64; 3], vertices: &[[f32; 3]], triangles: &[[u32; 3]]) -> SectorCollide {
        let mut b = Builder::default();
        let root = b.shape(vertices.iter().map(|&v| Vec3::from(v)).collect(), triangles.to_vec());
        if let Some(root) = root {
            b.place(root, Kind::Real, Vec3::ZERO, Mat3::IDENTITY);
        }
        b.finish(id, origin, Instant::now())
    }

    /// A hash of everything the cache file holds (the key left out): two builds with the same
    /// fingerprint are the same obstacles, byte for byte.
    pub fn fingerprint(&self) -> u64 {
        self.to_bytes(0).chunks(8).fold(0xcbf29ce484222325u64, |h, c| {
            let mut w = [0u8; 8];
            w[..c.len()].copy_from_slice(c);
            (h ^ u64::from_le_bytes(w)).wrapping_mul(0x100000001b3)
        })
    }

    fn to_bytes(&self, key: u128) -> Vec<u8> {
        let mut b = Vec::with_capacity(self.bytes() + 256);
        b.extend_from_slice(&MAGIC.to_le_bytes());
        b.extend_from_slice(&VERSION.to_le_bytes());
        b.extend_from_slice(&key.to_le_bytes());
        b.extend_from_slice(&self.id.x.to_le_bytes());
        b.extend_from_slice(&self.id.z.to_le_bytes());
        for v in self.origin {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for v in self.stats.placed {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for v in self.stats.triangles {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&self.stats.skipped.to_le_bytes());
        b.extend_from_slice(&self.stats.empty.to_le_bytes());
        fn put<T: Pod>(b: &mut Vec<u8>, v: &[T]) {
            b.extend_from_slice(&(v.len() as u64).to_le_bytes());
            b.extend_from_slice(bytemuck::cast_slice(v));
        }
        put(&mut b, &self.vertices);
        put(&mut b, &self.triangles);
        put(&mut b, &self.nodes);
        put(&mut b, &self.placed);
        put(&mut b, &self.cell_start);
        put(&mut b, &self.cell_items);
        put(&mut b, &self.items);
        b
    }

    fn from_bytes(b: &[u8], key: u128) -> Option<SectorCollide> {
        struct R<'a>(&'a [u8]);
        impl<'a> R<'a> {
            fn take(&mut self, n: usize) -> Option<&'a [u8]> {
                let (a, rest) = self.0.split_at_checked(n)?;
                self.0 = rest;
                Some(a)
            }
            fn u32(&mut self) -> Option<u32> {
                Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
            }
            fn u64(&mut self) -> Option<u64> {
                Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
            }
            fn pods<T: Pod>(&mut self) -> Option<Vec<T>> {
                let n = self.u64()? as usize;
                Some(bytemuck::pod_collect_to_vec(self.take(n.checked_mul(std::mem::size_of::<T>())?)?))
            }
        }
        let mut r = R(b);
        if r.u32()? != MAGIC || r.u32()? != VERSION || u128::from_le_bytes(r.take(16)?.try_into().ok()?) != key {
            return None;
        }
        let id = SectorId::new(r.u32()? as i32, r.u32()? as i32);
        let mut origin = [0.0; 3];
        for v in &mut origin {
            *v = f64::from_le_bytes(r.take(8)?.try_into().ok()?);
        }
        let mut stats = Stats { cached: true, ..Stats::default() };
        for v in &mut stats.placed {
            *v = r.u32()?;
        }
        for v in &mut stats.triangles {
            *v = r.u64()?;
        }
        stats.skipped = r.u32()?;
        stats.empty = r.u32()?;
        let c = SectorCollide { id, origin, vertices: r.pods()?, triangles: r.pods()?, nodes: r.pods()?, placed: r.pods()?, cell_start: r.pods()?, cell_items: r.pods()?, items: r.pods()?, stats };
        // Nothing read from disk may index out of range.
        let (nv, nt, nn, np) = (c.vertices.len() as u32, c.triangles.len() as u32, c.nodes.len() as u32, c.placed.len() as u32);
        let ok = c.cell_start.len() == GRID * GRID + 1
            && c.cell_start.windows(2).all(|w| w[0] <= w[1])
            && c.cell_start.last().copied() == Some(c.cell_items.len() as u32)
            && c.cell_items.iter().all(|&i| i < np)
            && c.placed.iter().all(|p| p.root < nn && p.item as usize <= c.items.len())
            && c.triangles.iter().flatten().all(|&i| i < nv)
            && c.nodes.iter().all(|n| if n.count == 0 { n.first.checked_add(1).is_some_and(|x| x < nn) } else { n.first.checked_add(n.count).is_some_and(|x| x <= nt) });
        ok.then_some(c)
    }
}

/// Collects shapes and placed copies, then lays out the grid.
#[derive(Default)]
struct Builder {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    nodes: Vec<Node>,
    placed: Vec<Placed>,
    /// Uids [`Placed::item`] counts into, and where each one is.
    items: Vec<u64>,
    item_at: std::collections::HashMap<u64, u32>,
    stats: Stats,
}

impl Builder {
    /// Adds a shape (points and triangles in its own frame) and returns its
    /// root node; None when it has no triangle.
    fn shape(&mut self, points: Vec<Vec3>, mut tris: Vec<[u32; 3]>) -> Option<u32> {
        tris.retain(|t| {
            let [a, b, c] = t.map(|i| points[i as usize]);
            (b - a).cross(c - a).length_squared() > 1e-12 && a.is_finite() && b.is_finite() && c.is_finite()
        });
        if tris.is_empty() {
            return None;
        }
        let vertex_base = self.vertices.len() as u32;
        self.vertices.extend(points.iter().map(|p| p.to_array()));
        let boxes: Vec<(Vec3, Vec3)> = tris.iter().map(|t| t.map(|i| points[i as usize])).map(|[a, b, c]| (a.min(b).min(c), a.max(b).max(c))).collect();
        let mut order: Vec<u32> = (0..tris.len() as u32).collect();
        let root = self.nodes.len() as u32;
        self.nodes.push(Node::default());
        // (node, first, count) over `order`.
        let mut todo = vec![(root, 0usize, order.len())];
        let tri_base = self.triangles.len() as u32;
        while let Some((node, first, count)) = todo.pop() {
            let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
            let (mut clo, mut chi) = (Vec3::MAX, Vec3::MIN);
            for &t in &order[first..first + count] {
                let b = boxes[t as usize];
                lo = lo.min(b.0);
                hi = hi.max(b.1);
                let c = (b.0 + b.1) * 0.5;
                clo = clo.min(c);
                chi = chi.max(c);
            }
            let span = chi - clo;
            let axis = if span.x >= span.y && span.x >= span.z { 0 } else if span.y >= span.z { 1 } else { 2 };
            if count <= LEAF || span[axis] <= 1e-6 && count <= 64 {
                self.nodes[node as usize] = Node { min: lo.to_array(), first: tri_base + first as u32, max: hi.to_array(), count: count as u32 };
                continue;
            }
            let mid = count / 2;
            order[first..first + count].select_nth_unstable_by(mid, |&a, &b| {
                let (ca, cb) = (boxes[a as usize].0[axis] + boxes[a as usize].1[axis], boxes[b as usize].0[axis] + boxes[b as usize].1[axis]);
                ca.total_cmp(&cb).then(a.cmp(&b))
            });
            let child = self.nodes.len() as u32;
            self.nodes.push(Node::default());
            self.nodes.push(Node::default());
            self.nodes[node as usize] = Node { min: lo.to_array(), first: child, max: hi.to_array(), count: 0 };
            todo.push((child, first, mid));
            todo.push((child + 1, first + mid, count - mid));
        }
        self.triangles.extend(order.iter().map(|&t| tris[t as usize].map(|i| i + vertex_base)));
        Some(root)
    }

    /// Appends a shape made on its own ([`Made::of`]): the same arrays [`Self::shape`] would have
    /// written here. Returns its root node and triangle count; None when it has no triangle.
    fn add(&mut self, m: Made) -> Option<(u32, u64)> {
        if m.nodes.is_empty() {
            return None;
        }
        let (vertex_base, tri_base, node_base) = (self.vertices.len() as u32, self.triangles.len() as u32, self.nodes.len() as u32);
        let count = m.triangles.len() as u64;
        self.vertices.extend(m.vertices);
        self.triangles.extend(m.triangles.iter().map(|t| t.map(|i| i + vertex_base)));
        // An inner node points at its first child, a leaf at its first triangle.
        self.nodes.extend(m.nodes.iter().map(|n| Node { first: n.first + if n.count == 0 { node_base } else { tri_base }, ..*n }));
        Some((node_base, count))
    }

    fn triangles_under(&self, root: u32) -> u64 {
        let mut n = 0;
        let mut todo = vec![root];
        while let Some(i) = todo.pop() {
            let node = self.nodes[i as usize];
            if node.count == 0 {
                todo.extend([node.first, node.first + 1]);
            } else {
                n += u64::from(node.count);
            }
        }
        n
    }

    /// [`Placed::item`] of a map item uid (0 for none).
    fn item_slot(&mut self, uid: u64) -> u32 {
        if uid == 0 {
            return 0;
        }
        *self.item_at.entry(uid).or_insert_with(|| {
            self.items.push(uid);
            self.items.len() as u32
        })
    }

    fn place(&mut self, root: u32, kind: Kind, local: Vec3, basis: Mat3) {
        self.place_counted(root, self.triangles_under(root), kind, local, basis, 0);
    }

    /// [`Self::place`] for a shape whose triangle count is known.
    fn place_counted(&mut self, root: u32, triangles: u64, kind: Kind, local: Vec3, basis: Mat3, item: u64) {
        if basis.determinant().abs() < 1e-9 || !local.is_finite() {
            self.stats.empty += 1;
            return;
        }
        let n = self.nodes[root as usize];
        let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
        for k in 0..8 {
            let c = Vec3::new(if k & 1 == 0 { n.min[0] } else { n.max[0] }, if k & 2 == 0 { n.min[1] } else { n.max[1] }, if k & 4 == 0 { n.min[2] } else { n.max[2] });
            let w = local + basis * c;
            lo = lo.min(w);
            hi = hi.max(w);
        }
        self.stats.placed[kind as usize] += 1;
        self.stats.triangles[kind as usize] += triangles;
        let item = self.item_slot(item);
        self.placed.push(Placed { local: local.to_array(), root, basis: basis.to_cols_array_2d(), inverse: basis.inverse().to_cols_array_2d(), min: lo.to_array(), kind: kind as u32, max: hi.to_array(), item });
    }

    fn finish(mut self, id: SectorId, origin: [f64; 3], started: Instant) -> SectorCollide {
        let mut counts = vec![0u32; GRID * GRID + 1];
        fn cells(p: &Placed) -> impl Iterator<Item = usize> {
            let (x0, x1, z0, z1) = (cell_of(p.min[0]), cell_of(p.max[0]), cell_of(p.min[2]), cell_of(p.max[2]));
            (x0..=x1).flat_map(move |x| (z0..=z1).map(move |z| z * GRID + x))
        }
        for p in &self.placed {
            for c in cells(p) {
                counts[c + 1] += 1;
            }
        }
        for i in 1..counts.len() {
            counts[i] += counts[i - 1];
        }
        let mut items = vec![0u32; *counts.last().unwrap() as usize];
        let mut at = counts.clone();
        for (i, p) in self.placed.iter().enumerate() {
            for c in cells(p) {
                items[at[c] as usize] = i as u32;
                at[c] += 1;
            }
        }
        self.stats.ms = started.elapsed().as_secs_f32() * 1000.0;
        SectorCollide { id, origin, vertices: self.vertices, triangles: self.triangles, nodes: self.nodes, placed: self.placed, cell_start: counts, cell_items: items, items: self.items, stats: self.stats }
    }
}

/// Triangles of the game's own shapes for one variant, in the model's frame.
fn real_shape(c: &Collision, variant: usize) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let (mut points, mut tris) = (Vec::new(), Vec::new());
    let Some((_, shapes)) = c.variants.get(variant).or(c.variants.first()) else { return (points, tris) };
    for s in shapes {
        let (q, at) = (Quat::from_array(s.rotation).normalize(), Vec3::from(s.position));
        let base = points.len() as u32;
        let mut put = |p: Vec3| points.push(at + q * p);
        match &s.form {
            Form::Box { size } => {
                let h = Vec3::from(*size) * 0.5;
                for k in 0..8 {
                    put(Vec3::new(if k & 1 == 0 { -h.x } else { h.x }, if k & 2 == 0 { -h.y } else { h.y }, if k & 4 == 0 { -h.z } else { h.z }));
                }
                for f in [[0, 1, 3, 2], [4, 6, 7, 5], [0, 4, 5, 1], [2, 3, 7, 6], [0, 2, 6, 4], [1, 5, 7, 3]] {
                    tris.push([base + f[0], base + f[1], base + f[2]]);
                    tris.push([base + f[0], base + f[2], base + f[3]]);
                }
            }
            Form::Cylinder { .. } | Form::Capsule { .. } => {
                // A capsule is taken as the cylinder that holds it (its end caps added to the depth).
                let (radius, depth) = match s.form { Form::Cylinder { radius, depth } => (radius, depth), Form::Capsule { radius, depth } => (radius, depth + 2.0 * radius), _ => unreachable!() };
                // The axis is the shape's own Z (measured, see the reader's doc).
                const N: u32 = 10;
                for k in 0..N {
                    let a = k as f32 / N as f32 * std::f32::consts::TAU;
                    put(Vec3::new(radius * a.cos(), radius * a.sin(), -0.5 * depth));
                    put(Vec3::new(radius * a.cos(), radius * a.sin(), 0.5 * depth));
                }
                for k in 0..N {
                    let (a, b) = (base + 2 * k, base + 2 * ((k + 1) % N));
                    tris.push([a, b, b + 1]);
                    tris.push([a, b + 1, a + 1]);
                    if k >= 2 {
                        tris.push([base, base + 2 * (k - 1), a]);
                        tris.push([base + 1, base + 2 * (k - 1) + 1, a + 1]);
                    }
                }
            }
            Form::Sphere { radius } => {
                // An octahedron around the sphere's middle, its faces touching the sphere.
                let r = radius * 1.732;
                for p in [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z] {
                    put(p * r);
                }
                for (x, y, z) in [(0, 2, 4), (0, 4, 3), (0, 3, 5), (0, 5, 2), (1, 4, 2), (1, 3, 4), (1, 5, 3), (1, 2, 5)] {
                    tris.push([base + x, base + y, base + z]);
                }
            }
            Form::Convex { piece } => {
                let Some(p) = c.pieces.get(*piece) else { continue };
                for v in &p.vertices {
                    put(Vec3::from(*v));
                }
                tris.extend(p.triangles.iter().map(|t| t.map(|i| base + u32::from(i))));
            }
        }
    }
    (points, tris)
}

/// Walls among the triangles of some submeshes: steeper than [`WALL_COS`] and,
/// when `min_height` is set, at least that tall.
fn walls(vertices: &[Vertex], indices: &[u32], subs: &[Submesh], which: &[u32], min_height: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let (mut points, mut tris): (Vec<Vec3>, Vec<[u32; 3]>) = (Vec::new(), Vec::new());
    let mut remap: BTreeMap<u32, u32> = BTreeMap::new();
    for &si in which {
        let Some(sub) = subs.get(si as usize) else { continue };
        let count = (sub.lod_count as usize).clamp(1, sub.lods.len());
        let lod = (0..count).rev().map(|i| sub.lods[i]).find(|l| l.index_count >= 3 && l.error <= LOD_ERROR).unwrap_or(sub.lods[0]);
        let Some(idx) = indices.get(lod.first_index as usize..(lod.first_index + lod.index_count) as usize) else { continue };
        // Indices count from the submesh's first vertex; a mesh that counts
        // from the start of the vertex array is told apart by its range.
        let local = idx.iter().all(|&i| i < sub.vertex_count);
        let base = if local { sub.vertex_base } else { 0 };
        remap.clear();
        for t in idx.chunks_exact(3) {
            let ids = [t[0] + base, t[1] + base, t[2] + base];
            if ids.iter().any(|&i| i as usize >= vertices.len()) {
                continue;
            }
            let [a, b, c] = ids.map(|i| Vec3::from(vertices[i as usize].pos));
            let n = (b - a).cross(c - a);
            let len = n.length();
            if len <= 1e-7 || n.y.abs() > WALL_COS * len {
                continue;
            }
            if a.y.max(b.y).max(c.y) - a.y.min(b.y).min(c.y) < min_height {
                continue;
            }
            tris.push(ids.map(|i| {
                *remap.entry(i).or_insert_with(|| {
                    points.push(Vec3::from(vertices[i as usize].pos));
                    points.len() as u32 - 1
                })
            }));
        }
    }
    (points, tris)
}

/// The variant of a model whose visible parts are the ones drawn.
fn drawn_variant(view: &MeshView<'_>, drawn: &[u32]) -> usize {
    let subs = view.submeshes();
    let parts = view.part_names().len();
    let mut has = vec![false; parts];
    let mut shown = vec![false; parts];
    for s in subs {
        if let Some(h) = has.get_mut(s.part as usize) {
            *h = true;
        }
    }
    for &d in drawn {
        if let Some(s) = subs.get(d as usize).and_then(|s| shown.get_mut(s.part as usize)) {
            *s = true;
        }
    }
    (0..view.variants().len()).find(|&v| (0..parts).all(|p| !has[p] || view.shows(v, p) == shown[p])).unwrap_or(0)
}

/// A shape with its tree, numbered from zero: made on any thread, appended by [`Builder::add`].
#[derive(Default)]
struct Made {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    nodes: Vec<Node>,
}

impl Made {
    fn of(points: Vec<Vec3>, tris: Vec<[u32; 3]>) -> Made {
        let mut b = Builder::default();
        match b.shape(points, tris) {
            Some(_) => Made { vertices: b.vertices, triangles: b.triangles, nodes: b.nodes },
            None => Made::default(),
        }
    }
}

/// One thing the serial pass does to the [`Builder`], in the order it does it.
enum Step {
    /// A new shape; it gets the next number within its mesh.
    Shape(Made),
    /// A copy of shape `shape` (number within the mesh) at an instance.
    /// `quiet`: an empty shape places nothing and counts nothing.
    Place { shape: u32, kind: Kind, inst: u32, quiet: bool },
    Empty,
    Skipped,
}

/// What one mesh of the package adds: its shapes and where they stand. Reads
/// and decodes, touches no shared state, so meshes can be done side by side.
/// A material that draws plants (the `grass`, `leaves` and `billboard` effects, or a texture under a
/// `vegetation` folder, as `wts-render`'s `is_vegetation` reads them): a generated mesh made only of
/// it has no obstacle.
fn is_plant(vfs: &Vfs, mat: &str) -> bool {
    let path = crate::terrain::split_tint(mat).0;
    let Ok(m) = wts_formats::material::Material::load(vfs, path) else { return false };
    m.effect.contains("grass") || m.effect.contains(".leaves") || m.effect.contains(".billboard") || m.base_texture().is_some_and(|t| t.contains("/vegetation/") && !t.contains("/decal/"))
}

fn mesh_steps(pkg: &SectorPackage, vfs: &Vfs, store: &Store, group: &[(u32, u32, u32, u32)], decoder: &mut Option<Decoder>, scratch: &mut CookedMesh) -> Vec<Step> {
    let mesh = group[0].0;
    let mut steps = Vec::new();
    let mut shapes = 0u32;
    // No fixed shape for free bodies (`SectorPackage::free`: the drive builds them as moving bodies) or for models with
    // no body at all (`SectorPackage::bodiless`) (spec world-content-2 22.4 items 1, 1.4 and 6).
    let free = |inst: u32| pkg.free.binary_search(&inst).is_ok() || pkg.bodiless.binary_search(&inst).is_ok();
    let instances = |f: &mut dyn FnMut(u32, Vec<u32>)| {
        let mut i = 0;
        while i < group.len() {
            let inst = group[i].1;
            let n = group[i..].iter().take_while(|d| d.1 == inst).count();
            if !free(inst) {
                f(inst, group[i..i + n].iter().map(|d| d.2).collect());
            }
            i += n;
        }
    };
    let mut i = 0;
    while i < group.len() {
        let inst = group[i].1;
        if free(inst) {
            steps.push(Step::Skipped);
        }
        i += group[i..].iter().take_while(|d| d.1 == inst).count();
    }
    if (mesh as usize) < pkg.models.len() {
        let path = &pkg.models[mesh as usize];
        if SKIP_WORDS.iter().any(|w| path.contains(w)) {
            instances(&mut |_, _| steps.push(Step::Skipped));
            return steps;
        }
        let pmc = collision::load(vfs, path).unwrap_or_else(|e| {
            eprintln!("collide: {e:#}");
            None
        });
        let view = decoder.as_mut().and_then(|dec| store.mesh(path, dec)).and_then(MeshView::new);
        // The model's `coll` parts shown in the drawn variant: one trimesh per variant, placed like
        // the picture (spec item-collision-and-curves section 9). A model can have them and a `.pmc` both.
        let pmg = format!("{}.pmg", path.trim_end_matches(".pmd"));
        let bytes = vfs.read(&pmg).ok();
        let mut coll = false;
        if let Some(bytes) = &bytes {
            // Which of the model's materials are `invis` (spec section 10.1): their pieces stop the body, never a
            // wheel. A material without a `substance` line is `static`, wheel ground.
            let invis: Vec<bool> = vfs
                .read(path)
                .ok()
                .and_then(|d| wts_formats::model::Descriptor::parse(&d).ok())
                .and_then(|d| d.materials.into_iter().next())
                .map(|mats| mats.iter().map(|m| wts_formats::material::Material::load(vfs, m).is_ok_and(|m| crate::curve_coll::group_of(crate::curve_coll::substance_id(m.substance.as_deref())) == 3)).collect())
                .unwrap_or_default();
            // One shape per drawn variant and set of listed optional `_col*` parts: a model with flag bit 16 or a
            // prefab with bit 4 lists them through `wts_formats::optional_parts`, so collision follows what is drawn.
            let mut by_variant: BTreeMap<(usize, Vec<u64>), [Option<u32>; 2]> = BTreeMap::new();
            instances(&mut |inst, subs| {
                let drawn = view.as_ref().map_or(0, |v| drawn_variant(v, &subs));
                let at = pkg.coll_parts.partition_point(|c| c.0 < inst);
                let listed: Vec<u64> = pkg.coll_parts[at..].iter().take_while(|c| c.0 == inst).map(|c| c.1).collect();
                let shape = *by_variant.entry((drawn, listed.clone())).or_insert_with(|| {
                    let keep = |p: usize| view.as_ref().is_none_or(|v| v.shows(drawn, p) || v.part_names().get(p).is_some_and(|t| listed.contains(t)));
                    let (cp, ct, mats) = wts_formats::model::collision_mesh_materials(bytes, &keep).unwrap_or_else(|e| {
                        eprintln!("collide: {pmg}: {e:#}");
                        Default::default()
                    });
                    // Every triangle of a `coll` part, floors too, whichever way it faces (spec section 10):
                    // wheel ground unless its piece's substance is `invis`.
                    let cp: Vec<Vec3> = cp.into_iter().map(Vec3::from).collect();
                    let is_invis = |m: u32| invis.get(m as usize).copied().unwrap_or(false);
                    let (ground, body): (Vec<_>, Vec<_>) = ct.iter().zip(&mats).partition(|(_, m)| !is_invis(**m));
                    [ground, body].map(|list| {
                        (!list.is_empty()).then(|| {
                            steps.push(Step::Shape(Made::of(cp.clone(), list.into_iter().map(|(t, _)| *t).collect())));
                            shapes += 1;
                            shapes - 1
                        })
                    })
                });
                for (shape, kind) in shape.into_iter().zip([Kind::Coll, Kind::CollInvis]) {
                    if let Some(shape) = shape {
                        coll = true;
                        steps.push(Step::Place { shape, kind, inst, quiet: false });
                    }
                }
            });
        }
        match (&pmc, &view) {
            (Some(c), _) => {
                let mut real: BTreeMap<usize, u32> = BTreeMap::new();
                instances(&mut |inst, subs| {
                    // The file's variant with the name of the drawn one; else by number.
                    let drawn = view.as_ref().map_or(0, |v| drawn_variant(v, &subs));
                    let name = view.as_ref().and_then(|v| v.variants().get(drawn)).map(|&t| wts_formats::token_text(t));
                    let variant = name.and_then(|n| c.variants.iter().position(|v| v.0 == n)).unwrap_or(if drawn < c.variants.len() { drawn } else { 0 });
                    let shape = *real.entry(variant).or_insert_with(|| {
                        let (points, tris) = real_shape(c, variant);
                        steps.push(Step::Shape(Made::of(points, tris)));
                        shapes += 1;
                        shapes - 1
                    });
                    steps.push(Step::Place { shape, kind: Kind::Real, inst, quiet: false });
                });
            }
            // No `.pmc` and no `coll` part: drive-through (specs item-collision-and-curves 1.1, 9).
            _ if coll => {}
            (None, Some(_)) => instances(&mut |_, _| steps.push(Step::Empty)),
            (None, None) => instances(&mut |_, _| steps.push(Step::Empty)),
        }
    } else if let Some(i) = pkg.generated_index(mesh) {
        // Roads, terrain and curve items (fences, rails, walls, banks) have no collision file: ground or drive-through.
        // Kept for the day a curve model with a `.pmc` is bent (2 of 1,255; unknown whether the bent copy gets a shape).
        if !WALLS_FROM_VISIBLE || !matches!(pkg.mesh_classes.get(i), Some(MeshClass::Road | MeshClass::Item)) {
            return steps;
        }
        // Tree walls, hedges and grass strips are pictures of plants: nothing to run into.
        let mut soft: BTreeMap<u32, bool> = BTreeMap::new();
        let mut passable: Vec<u32> = Vec::new();
        if matches!(pkg.mesh_classes.get(i), Some(MeshClass::Item)) {
            for d in group {
                let plant = *soft.entry(d.3).or_insert_with(|| pkg.materials.get(d.3 as usize).is_some_and(|m| is_plant(vfs, m)));
                if plant {
                    passable.push(d.2);
                }
            }
        }
        pkg.decode_mesh(i, scratch);
        let mut seen: BTreeMap<Vec<u32>, u32> = BTreeMap::new();
        instances(&mut |inst, subs| {
            let subs: Vec<u32> = subs.into_iter().filter(|s| !passable.contains(s)).collect();
            let shape = *seen.entry(subs).or_insert_with_key(|k| {
                let (points, tris) = walls(&scratch.vertices, &scratch.indices, &scratch.submeshes, k, BENT_MIN_HEIGHT);
                steps.push(Step::Shape(Made::of(points, tris)));
                shapes += 1;
                shapes - 1
            });
            steps.push(Step::Place { shape, kind: Kind::Bent, inst, quiet: true });
        });
    }
    steps
}

/// Builds the obstacles of a package. `vfs` is read for `.pmc` files and
/// `store` for the visible models. Decodes meshes: call it from a job.
pub fn build(pkg: &SectorPackage, vfs: &Vfs, store: &Store) -> SectorCollide {
    build_on(pkg, vfs, store, None)
}

/// Meshes handed to the workers at a time by [`build_on`]: bounds what is
/// held between the two passes.
const WINDOW: usize = 512;

/// [`build`] with the meshes' shapes made on `jobs` (streaming class), many at
/// a time. The result is the same bytes as the one-thread build: the shapes
/// are made side by side, then put into the tree one mesh after the other in
/// the package's order.
pub fn build_on(pkg: &SectorPackage, vfs: &Vfs, store: &Store, jobs: Option<&wts_jobs::Jobs>) -> SectorCollide {
    wts_trace::span!("collide_build");
    let started = Instant::now();
    let mut b = Builder::default();
    // What is drawn where: (mesh, instance) with its submeshes.
    let mut draws: Vec<(u32, u32, u32, u32)> = pkg.draws.iter().map(|d| (d.mesh, d.instance, d.submesh, d.material)).collect();
    draws.sort_unstable();
    draws.dedup();
    // One group per mesh.
    let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
    let mut at = 0;
    while at < draws.len() {
        let mesh = draws[at].0;
        let end = at + draws[at..].iter().take_while(|d| d.0 == mesh).count();
        groups.push(at..end);
        at = end;
    }
    thread_local! {
        static TOOLS: std::cell::RefCell<(Option<Decoder>, CookedMesh)> = std::cell::RefCell::new((Decoder::new().ok(), CookedMesh::default()));
    }
    let steps_of = |g: &std::ops::Range<usize>| {
        TOOLS.with(|t| {
            let (decoder, scratch) = &mut *t.borrow_mut();
            mesh_steps(pkg, vfs, store, &draws[g.clone()], decoder, scratch)
        })
    };
    for window in groups.chunks(WINDOW) {
        let made: Vec<Vec<Step>> = match jobs {
            Some(jobs) if window.len() > 1 => {
                let slots: Vec<std::sync::Mutex<Vec<Step>>> = window.iter().map(|_| std::sync::Mutex::new(Vec::new())).collect();
                jobs.par_for_at(wts_jobs::Priority::Streaming, "collide shapes", 0..window.len(), 1, |r| {
                    for i in r {
                        wts_trace::span!("collide mesh");
                        *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = steps_of(&window[i]);
                    }
                });
                slots.into_iter().map(|s| s.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
            }
            _ => window.iter().map(steps_of).collect(),
        };
        // In the package's order, as one thread would have done it.
        for steps in made {
            let mut roots: Vec<Option<(u32, u64)>> = Vec::new();
            for step in steps {
                match step {
                    Step::Shape(made) => roots.push(b.add(made)),
                    Step::Place { shape, kind, inst, quiet } => {
                        let root = roots[shape as usize];
                        if quiet && root.is_none() {
                            continue;
                        }
                        match (root, pkg.instances.get(inst as usize)) {
                            (Some((root, tris)), Some(i)) => b.place_counted(root, tris, kind, Vec3::from(i.local), Mat3::from_cols_array_2d(&i.basis), pkg.instance_items.get(inst as usize).copied().unwrap_or(0)),
                            _ => b.stats.empty += 1,
                        }
                    }
                    Step::Empty => b.stats.empty += 1,
                    Step::Skipped => b.stats.skipped += 1,
                }
            }
        }
    }
    // Curve items: their collision parts bent along the curve, already in sector coordinates (spec
    // item-collision-and-curves 11.4; `curve_coll.rs`). Static map shapes: wheel ground and wall, `invis` body only.
    for i in 0..pkg.curve_coll.shapes.len() {
        let (points, tris, invis) = pkg.curve_coll.shape(i);
        let made = Made::of(points.into_iter().map(Vec3::from).collect(), tris);
        match b.add(made) {
            Some((root, tris)) => b.place_counted(root, tris, if invis { Kind::CollInvis } else { Kind::Coll }, Vec3::ZERO, Mat3::IDENTITY, 0),
            None => b.stats.empty += 1,
        }
    }
    b.finish(pkg.id, pkg.origin, started)
}

/// The cache file of a sector's obstacles.
pub fn cache_path(builder: &SectorBuilder, id: SectorId) -> PathBuf {
    builder.cache_dir().join("collide").join(format!("sec{:+05}{:+05}.wcol", id.x, id.z))
}

/// A sector's obstacles from the disk cache alone: None when they are not
/// there or were made from other inputs. Blocks on the read.
pub fn load_cached(builder: &SectorBuilder, id: SectorId) -> Option<SectorCollide> {
    let started = Instant::now();
    let mut c = SectorCollide::from_bytes(&std::fs::read(cache_path(builder, id)).ok()?, builder.key(id))?;
    c.stats.ms = started.elapsed().as_secs_f32() * 1000.0;
    Some(c)
}

/// The obstacles of a package: read from the disk cache when the sector's key
/// matches, else built and written there. Blocks; call it from a job.
pub fn load_or_build(builder: &SectorBuilder, pkg: &SectorPackage, vfs: &Vfs, store: &Store) -> SectorCollide {
    let started = Instant::now();
    let key = builder.key(pkg.id);
    let path = cache_path(builder, pkg.id);
    if let Some(mut c) = std::fs::read(&path).ok().and_then(|bytes| SectorCollide::from_bytes(&bytes, key)) {
        c.stats.ms = started.elapsed().as_secs_f32() * 1000.0;
        return c;
    }
    let c = build_on(pkg, vfs, store, Some(builder.jobs()));
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, c.to_bytes(key))?;
        std::fs::rename(&tmp, &path)
    };
    if let Err(e) = write() {
        eprintln!("collide cache {}: {e}", path.display());
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wall() -> SectorCollide {
        // A wall 10 m long and 3 m tall at x = 100, plus a far one.
        let v = [[100.0, 0.0, 50.0], [100.0, 0.0, 60.0], [100.0, 3.0, 60.0], [100.0, 3.0, 50.0], [3000.0, 0.0, 3000.0], [3000.0, 2.0, 3000.0], [3001.0, 0.0, 3000.0]];
        SectorCollide::from_triangles(SectorId::new(0, 0), [0.0; 3], &v, &[[0, 1, 2], [0, 2, 3], [4, 5, 6]])
    }

    #[test]
    fn a_query_finds_only_what_its_box_touches() {
        let c = wall();
        let mut n = 0;
        c.query(Vec3::new(99.0, 0.5, 55.0), Vec3::new(101.0, 2.0, 56.0), &mut |_, _| n += 1);
        assert_eq!(n, 2);
        n = 0;
        c.query(Vec3::new(90.0, 0.5, 55.0), Vec3::new(95.0, 2.0, 56.0), &mut |_, _| n += 1);
        assert_eq!(n, 0);
        n = 0;
        c.query(Vec3::new(-10.0, -10.0, -10.0), Vec3::new(4010.0, 10.0, 4010.0), &mut |_, _| n += 1);
        assert_eq!(n, 3);
        // Every triangle names a real placed copy.
        let mut copies = Vec::new();
        c.query_copies(Vec3::new(-10.0, -10.0, -10.0), Vec3::new(4010.0, 10.0, 4010.0), &mut |i, _, _| copies.push(i));
        assert_eq!(copies.len(), 3);
        assert!(copies.iter().all(|&i| (i as usize) < c.placed().len()));
    }

    #[test]
    fn the_cache_layout_round_trips_and_checks_its_key() {
        let c = wall();
        let bytes = c.to_bytes(7);
        assert!(SectorCollide::from_bytes(&bytes, 8).is_none());
        let d = SectorCollide::from_bytes(&bytes, 7).unwrap();
        assert_eq!((d.vertices, d.triangles, d.placed.len(), d.cell_items), (c.vertices, c.triangles, c.placed.len(), c.cell_items));
        assert!(SectorCollide::from_bytes(&bytes[..bytes.len() - 3], 7).is_none());
    }

    #[test]
    fn a_box_shape_is_twelve_triangles_of_full_size() {
        let c = Collision { variants: vec![("default".into(), vec![collision::Shape { name: "b".into(), position: [1.0, 2.0, 3.0], rotation: [0.0, 0.0, 0.0, 1.0], form: Form::Box { size: [2.0, 4.0, 6.0] } }])], pieces: Vec::new() };
        let (points, tris) = real_shape(&c, 0);
        assert_eq!(tris.len(), 12);
        let lo = points.iter().fold(Vec3::MAX, |a, p| a.min(*p));
        let hi = points.iter().fold(Vec3::MIN, |a, p| a.max(*p));
        assert_eq!((lo, hi), (Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 4.0, 6.0)));
    }
}
