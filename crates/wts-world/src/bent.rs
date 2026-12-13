//! Models bent along a curve, kept as a recipe instead of as vertices.
//!
//! A road template or a curve model (fence, rail, wall, wire) is one small
//! model piece laid in many copies along a Hermite curve. Baked, every copy
//! is its own vertices, indices and meshlets: in the densest gate-route
//! sector that was 24.5 million vertices and 1,020 MiB (measured 2026-12-05).
//! The recipe keeps what the copies share once and what differs as a few
//! numbers:
//!
//! - [`SourcePiece`]: one model piece, cooked once (vertices, LOD index lists,
//!   meshlets), shared by every copy in the package;
//! - [`BendParams`]: one use of a model on one curve (the curve, how many
//!   copies, offsets);
//! - [`Segment`]: one copy of one piece, 12 bytes.
//!
//! [`BentMesh::expand`] turns the recipe into the `CookedMesh` the renderer
//! uploads: it bends every vertex, repeats each piece's index lists and
//! meshlets per copy, packs the meshlets of neighboring copies together (up
//! to 64 vertices and 124 triangles, the cooker's limits) and computes their
//! bounds from the bent positions. The whole-area build and the sector
//! package both expand through this one function, so they give the same
//! vertices.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, Vec3};
use wts_cook::mesh::{EXTRAS_INDEXED, MESHLET_TRIANGLES, MESHLET_VERTICES, PieceExtra, VertexExtra, oct_encode};
use wts_cook::{CookedMesh, GpuMeshlet, Lod, MAX_LODS, MeshInput, Submesh, Vertex, cook_mesh};
use wts_formats::map::Node;
use wts_formats::map::kdop::{self, node_forward, node_position};
use wts_formats::model::Model;

use crate::road_rules::RoadCurve;

/// Roll of a node (spec road-node-roll 3.1): `atan2(y of the node's +X axis, y of its up axis)`, positive when
/// the +X side (the right of travel) is up. Not the angle of the up vector from level: for a pitched node the two
/// differ. Zero when the node is within 0.11 degrees of vertical, as the game's Euler split gives.
pub fn node_roll(n: &Node) -> f64 {
    let x = DVec3::from(kdop::rotate(n.rotation, [1.0, 0.0, 0.0]));
    let up = DVec3::from(kdop::rotate(n.rotation, [0.0, 1.0, 0.0]));
    if DVec3::from(node_forward(n)).y.abs() >= 1.569_f64.sin() {
        return 0.0;
    }
    x.y.atan2(up.y)
}

/// The Hermite curve between two map nodes: end points and tangents (the
/// node directions scaled by the chord length), world frame.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct CurveRec {
    pub p0: [f64; 3],
    pub m0: [f64; 3],
    pub p1: [f64; 3],
    pub m1: [f64; 3],
    /// Roll of the cross-section about the curve's direction at the start and the end, radians, positive
    /// when the right side is up. Blended `r0 + (r1 - r0) * (3t^2 - 2t^3)` (spec road-node-roll 3.2).
    pub r0: f64,
    pub r1: f64,
    /// Heading at exactly t = 0 and t = 1 when it is not the tangent: the straight path's node forwards (item-collision-and-curves
    /// 14.1 item 3). A zero vector means the tangent. Used by the CPU frame only.
    pub f0: [f64; 3],
    pub f1: [f64; 3],
}

impl CurveRec {
    pub fn from_nodes(a: &Node, b: &Node) -> Self {
        let (p0, p1) = (DVec3::from(node_position(a)), DVec3::from(node_position(b)));
        let chord = p0.distance(p1);
        let (m0, m1) = (DVec3::from(node_forward(a)) * chord, DVec3::from(node_forward(b)) * chord);
        CurveRec { p0: p0.to_array(), m0: m0.to_array(), p1: p1.to_array(), m1: m1.to_array(), r0: 0.0, r1: 0.0, f0: [0.0; 3], f1: [0.0; 3] }
    }

    /// roads-complete R2.2: the curve of two nodes for an item of length `length` and tangent factor `factor`
    /// (`crate::item_curve::tangent_factor`): control points `p0 + F0 L factor` and `p1 - F1 L factor`, so the
    /// Hermite slopes are three times those offsets. [code]
    pub fn from_nodes_len(a: &Node, b: &Node, length: f32, factor: f32) -> Self {
        let (p0, p1) = (DVec3::from(node_position(a)), DVec3::from(node_position(b)));
        let k = f64::from(length) * f64::from(factor) * 3.0;
        let (m0, m1) = (DVec3::from(node_forward(a)) * k, DVec3::from(node_forward(b)) * k);
        CurveRec { p0: p0.to_array(), m0: m0.to_array(), p1: p1.to_array(), m1: m1.to_array(), r0: 0.0, r1: 0.0, f0: [0.0; 3], f1: [0.0; 3] }
    }

    /// Curve item with item flag bit 21: the straight lerp between the nodes, heading the chord (14.1 [code]). The
    /// node forwards at exactly t = 0 and 1 and the start/end offsets are not applied here (open, see 14.6).
    pub fn from_nodes_straight(a: &Node, b: &Node, _length: f32) -> Self {
        CurveRec { f0: node_forward(a).map(f64::from), f1: node_forward(b).map(f64::from), ..Self::line(node_position(a), node_position(b)) }
    }

    /// Whether this is the straight path of item flag bit 21 (it has node forwards for its two ends).
    pub fn is_straight(&self) -> bool {
        self.f0 != [0.0; 3] || self.f1 != [0.0; 3]
    }

    /// The straight path with the sub-curve's start and end offsets (sideways, up) put into its end points before the lerp
    /// (item-collision-and-curves 14.1 item 2); each offset is along the frame at its end.
    pub fn with_end_offsets(&self, start: [f64; 2], end: [f64; 2]) -> Self {
        let (p0, r0, u0, _) = self.frame(0.0);
        let (p1, r1, u1, _) = self.frame(1.0);
        let (a, b) = (p0 + r0 * start[0] + u0 * start[1], p1 + r1 * end[0] + u1 * end[1]);
        CurveRec { f0: self.f0, f1: self.f1, ..Self::line(a.to_array(), b.to_array()) }
    }

    /// This curve with the roll stored in nodes `a` and `b` (see [`node_roll`]; spec road-node-roll).
    pub fn with_node_roll(mut self, a: &Node, b: &Node) -> Self {
        self.r0 = node_roll(a);
        self.r1 = node_roll(b);
        self
    }

    /// The same curve travelled the other way: right and left swap, so the roll changes sign.
    pub fn reversed(&self) -> Self {
        CurveRec { p0: self.p1, p1: self.p0, m0: self.m1.map(|v| -v), m1: self.m0.map(|v| -v), r0: -self.r1, r1: -self.r0, f0: self.f1.map(|v| -v), f1: self.f0.map(|v| -v) }
    }

    /// The straight line from `p0` to `p1`.
    pub fn line(p0: [f64; 3], p1: [f64; 3]) -> Self {
        let m = (DVec3::from(p1) - DVec3::from(p0)).to_array();
        CurveRec { p0, m0: m, p1, m1: m, r0: 0.0, r1: 0.0, f0: [0.0; 3], f1: [0.0; 3] }
    }

    /// Point and tangent at `t`.
    pub fn at(&self, t: f64) -> (DVec3, DVec3) {
        let (p0, m0, p1, m1) = (DVec3::from(self.p0), DVec3::from(self.m0), DVec3::from(self.p1), DVec3::from(self.m1));
        let (t2, t3) = (t * t, t * t * t);
        let p = (2.0 * t3 - 3.0 * t2 + 1.0) * p0 + (t3 - 2.0 * t2 + t) * m0 + (-2.0 * t3 + 3.0 * t2) * p1 + (t3 - t2) * m1;
        let d = (6.0 * t2 - 6.0 * t) * p0 + (3.0 * t2 - 4.0 * t + 1.0) * m0 + (-6.0 * t2 + 6.0 * t) * p1 + (3.0 * t2 - 2.0 * t) * m1;
        (p, d)
    }

    /// The local frame at `t`: point, right, up, forward; right and up carry the roll (curve items).
    pub fn frame(&self, t: f64) -> (DVec3, DVec3, DVec3, DVec3) {
        let (p, right, up, up0, fwd) = self.frame_parts(t);
        let _ = up0;
        (p, right, up, fwd)
    }

    /// The frame of a road: right carries the roll (a point `d` along it is `d sin(roll) cos(pitch)` higher),
    /// up does not (template vertex heights ride on the unrolled up; spec road-node-roll 3.3).
    pub fn frame_road(&self, t: f64) -> (DVec3, DVec3, DVec3, DVec3) {
        // Road-node-roll 3.2: the road-rules curve (cubic through p0, p0 + t0, p1 - t1, p1; roll blended by
        // smoothstep on the angle). Hermite slopes m are three times the control offsets.
        let c = RoadCurve { p0: DVec3::from(self.p0), p1: DVec3::from(self.p1), t0: DVec3::from(self.m0) / 3.0, t1: DVec3::from(self.m1) / 3.0, r0: self.r0, r1: self.r1 };
        let (p, tan) = c.at(t);
        let flat = DVec3::new(tan.x, 0.0, tan.z).try_normalize().unwrap_or(DVec3::NEG_Z);
        let h = DVec3::new(-flat.z, 0.0, flat.x);
        let fwd = tan.try_normalize().unwrap_or(DVec3::NEG_Z);
        let up0 = h.cross(fwd).try_normalize().unwrap_or(DVec3::Y);
        let (s, co) = c.roll(t).sin_cos();
        (p, h * co + up0 * s, up0, fwd)
    }

    fn frame_parts(&self, t: f64) -> (DVec3, DVec3, DVec3, DVec3, DVec3) {
        let (p, mut d) = self.at(t);
        // The straight path heads along the node forwards at exactly t = 0 and t = 1 (14.1 item 3).
        if t == 0.0 && self.f0 != [0.0; 3] {
            d = DVec3::from(self.f0);
        } else if t == 1.0 && self.f1 != [0.0; 3] {
            d = DVec3::from(self.f1);
        }
        let flat = DVec3::new(d.x, 0.0, d.z).try_normalize().unwrap_or(DVec3::NEG_Z);
        let right = DVec3::new(-flat.z, 0.0, flat.x);
        let fwd = d.try_normalize().unwrap_or(DVec3::NEG_Z);
        let up = right.cross(fwd).try_normalize().unwrap_or(DVec3::Y);
        if self.r0 == 0.0 && self.r1 == 0.0 {
            return (p, right, up, up, fwd);
        }
        let (s, c) = (self.r0 + (self.r1 - self.r0) * (t * t * (3.0 - 2.0 * t))).sin_cos();
        (p, right * c + up * s, up * c - right * s, up, fwd)
    }
}

/// A curve model on a subcurve (see `items.rs`).
pub const KIND_CURVE: u32 = 0;
/// A road template on the road's right side (see `build::bend_template`).
pub const KIND_TEMPLATE_RIGHT: u32 = 1;
/// A road template on the left side, laid turned half round.
pub const KIND_TEMPLATE_LEFT: u32 = 2;

/// One use of a model on one curve.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct BendParams {
    pub kind: u32,
    /// Copies of the model along the curve.
    pub copies: u32,
    /// The model's largest Z (where a copy starts).
    pub z_hi: f32,
    /// The model's length on Z that one copy covers.
    pub div: f32,
    /// Curve models: scale of width and height.
    pub scale: f32,
    /// Templates: distance from the centre line.
    pub offset: f32,
    /// Curve models: sideways and up offset at the curve's start and end.
    pub start_off: [f32; 2],
    pub end_off: [f32; 2],
    /// Curve models: the part of the curve one copy covers.
    pub cover: f64,
    pub curve: CurveRec,
}

impl BendParams {
    /// World position and normal of model vertex `v` (normal `n`) in copy `k`.
    #[inline]
    pub fn bend(&self, k: u32, v: [f32; 3], n: [f32; 3]) -> (DVec3, DVec3) {
        self.place(&self.frame_at(k, v[2]), v, n)
    }

    /// The curve frame a vertex at model depth `z` in copy `k` sits in. It depends on `z` and
    /// `k` only, so the vertices of one row of a piece share one (see [`BendCache`]).
    #[inline]
    pub fn frame_at(&self, k: u32, z: f32) -> BendFrame {
        let along = f64::from(((self.z_hi - z) / self.div).clamp(0.0, 1.0));
        if self.kind == KIND_CURVE {
            let t0 = f64::from(k) / f64::from(self.copies);
            let t = (t0 + along * self.cover).min(1.0);
            let off = [
                f64::from(self.start_off[0]) * (1.0 - t) + f64::from(self.end_off[0]) * t,
                f64::from(self.start_off[1]) * (1.0 - t) + f64::from(self.end_off[1]) * t,
            ];
            let (p, right, up, fwd) = self.curve.frame(t);
            BendFrame { p, right, up, fwd, off }
        } else {
            let along = if self.kind == KIND_TEMPLATE_LEFT { 1.0 - along } else { along };
            let t = (f64::from(k) + along) / f64::from(self.copies);
            let (p, right, up, fwd) = self.curve.frame_road(t);
            BendFrame { p, right, up, fwd, off: [0.0; 2] }
        }
    }

    /// World position and normal of vertex `v` (normal `n`) in `frame` (from [`Self::frame_at`] for `v[2]`).
    #[inline]
    pub fn place(&self, f: &BendFrame, v: [f32; 3], n: [f32; 3]) -> (DVec3, DVec3) {
        if self.kind == KIND_CURVE {
            let world = f.p + f.right * (f64::from(v[0] * self.scale) + f.off[0]) + f.up * (f64::from(v[1] * self.scale) + f.off[1]);
            (world, f.right * f64::from(n[0]) + f.up * f64::from(n[1]) - f.fwd * f64::from(n[2]))
        } else {
            let (x, nx, nz) = if self.kind == KIND_TEMPLATE_LEFT { (-(v[0] + self.offset), -n[0], -n[2]) } else { (v[0] + self.offset, n[0], n[2]) };
            let world = f.p + f.right * f64::from(x) + f.up * f64::from(v[1]);
            (world, f.right * f64::from(nx) + f.up * f64::from(n[1]) - f.fwd * f64::from(nz))
        }
    }
}

/// A curve frame: point, right, up and forward, and a curve model's sideways and up offset there.
#[derive(Clone, Copy)]
pub struct BendFrame {
    p: DVec3,
    right: DVec3,
    up: DVec3,
    fwd: DVec3,
    off: [f64; 2],
}

/// Remembers the frames of one copy's rows: the vertices of a piece share a few model depths, and a
/// frame (curve point, tangent, normalizations) costs more than the placing of a vertex. Direct
/// mapped by the depth's bits; a hit is exact, so the result is the one `bend` gives.
pub struct BendCache {
    slots: Vec<Option<(u32, u32, BendFrame)>>,
    generation: u32,
}

impl BendCache {
    const SLOTS: usize = 256;

    pub fn new() -> Self {
        BendCache { slots: vec![None; Self::SLOTS], generation: 0 }
    }

    /// Forget everything: the next vertex belongs to another copy or another use.
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// `p.bend(k, v, n)`, reusing the frame of an earlier vertex at the same depth in this copy.
    #[inline]
    pub fn bend(&mut self, p: &BendParams, k: u32, v: [f32; 3], n: [f32; 3]) -> (DVec3, DVec3) {
        let bits = v[2].to_bits();
        let at = (bits.wrapping_mul(0x9E37_79B1) >> 24) as usize % Self::SLOTS;
        if CACHE_OFF.load(std::sync::atomic::Ordering::Relaxed) {
            return p.bend(k, v, n);
        }
        let f = match self.slots[at] {
            Some((g, b, f)) if g == self.generation && b == bits => f,
            _ => {
                let f = p.frame_at(k, v[2]);
                self.slots[at] = Some((self.generation, bits, f));
                f
            }
        };
        p.place(&f, v, n)
    }
}

impl Default for BendCache {
    fn default() -> Self {
        Self::new()
    }
}

/// One copy of one piece.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct Segment {
    /// Into [`BentMesh::params`].
    pub params: u32,
    /// Into the package's piece table.
    pub piece: u32,
    /// Which copy along the curve.
    pub k: u32,
}

/// One LOD of a piece: ranges into its index and meshlet lists.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct PieceLod {
    pub first_index: u32,
    pub index_count: u32,
    pub first_meshlet: u32,
    pub meshlet_count: u32,
    pub error: f32,
}

/// One piece of a model, cooked once and not bent.
#[derive(Debug, Clone, Default)]
pub struct SourcePiece {
    pub pos: Vec<[f32; 3]>,
    pub nrm: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    /// Vertex colour and UV sets 1 and 2, one per vertex, or empty when the
    /// model piece has none of them (then the base layer of its effect is all it needs).
    pub ext: Vec<VertexExtra>,
    /// Every LOD's triangles, vertex numbers within the piece.
    pub indices: Vec<u32>,
    pub meshlet_vertices: Vec<u32>,
    /// One `u32` per triangle: three meshlet-local vertex numbers, a byte each.
    pub meshlet_triangles: Vec<u32>,
    /// Per meshlet: offset into `meshlet_vertices`, offset into
    /// `meshlet_triangles`, vertex count | triangle count << 8.
    pub meshlets: Vec<[u32; 3]>,
    pub lods: [PieceLod; MAX_LODS],
    /// 0 when the piece has no triangle.
    pub lod_count: u32,
}

impl SourcePiece {
    /// What the extras hold: 0 nothing (or no extras), 1 a colour, 2 also a UV set 1 of
    /// its own, 3 also a UV set 2 that differs from set 1.
    pub fn ext_rank(&self) -> u8 {
        let mut rank = u8::from(!self.ext.is_empty());
        for (x, uv) in self.ext.iter().zip(&self.uv) {
            if x.uv2 != x.uv1 {
                return 3;
            }
            if x.uv1 != *uv {
                rank = 2;
            }
        }
        rank
    }
    /// Cooks one model piece (LODs and meshlets from `wts_cook::cook_mesh`).
    pub fn cook(positions: &[[f32; 3]], normals: &[[f32; 3]], uvs: &[[f32; 2]], indices: &[u32]) -> Self {
        Self::cook_ex(positions, normals, uvs, indices, PieceExtra::default())
    }

    /// [`Self::cook`] with the piece's optional streams. The cooker keeps the
    /// vertex order, so an extra sits at its vertex's number; the defaults for
    /// a missing stream are the cooker's (`wts_cook::cook_mesh_ex`).
    pub fn cook_ex(positions: &[[f32; 3]], normals: &[[f32; 3]], uvs: &[[f32; 2]], indices: &[u32], e: PieceExtra<'_>) -> Self {
        let n = positions.len();
        let m = cook_mesh(&[MeshInput { material: 0, part: 0, positions, normals, uvs, indices }]);
        let mut out = SourcePiece {
            pos: positions.to_vec(),
            nrm: (0..n).map(|i| normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0])).collect(),
            uv: (0..n).map(|i| uvs.get(i).copied().unwrap_or([0.0; 2])).collect(),
            ..Default::default()
        };
        if !e.colors.is_empty() || !e.uv1.is_empty() || !e.uv2.is_empty() {
            out.ext = (0..n)
                .map(|i| {
                    let uv1 = e.uv1.get(i).copied().unwrap_or(out.uv[i]);
                    VertexExtra { color: e.colors.get(i).copied().unwrap_or([128; 4]), uv1, uv2: e.uv2.get(i).copied().unwrap_or(uv1), spare: 0 }
                })
                .collect();
            // Streams that say what a missing stream says are not kept.
            if out.ext.iter().zip(&out.uv).all(|(x, uv)| x.color == [128; 4] && x.uv1 == *uv && x.uv2 == *uv) {
                out.ext = Vec::new();
            }
        }
        let Some(sub) = m.submeshes.first() else { return out };
        out.lod_count = sub.lod_count;
        for (l, lod) in sub.lods.iter().enumerate() {
            out.lods[l] = PieceLod { first_index: lod.first_index, index_count: lod.index_count, first_meshlet: lod.first_meshlet, meshlet_count: lod.meshlet_count, error: lod.error };
        }
        out.meshlets = m.meshlets.iter().map(|x| [x.vertex_offset, x.triangle_offset, x.counts]).collect();
        out.indices = m.indices;
        out.meshlet_vertices = m.meshlet_vertices;
        out.meshlet_triangles = m.meshlet_triangles;
        out
    }

    /// Memory the piece holds, bytes.
    pub fn bytes(&self) -> usize {
        use std::mem::size_of_val as s;
        s(&self.pos[..]) + s(&self.nrm[..]) + s(&self.uv[..]) + s(&self.ext[..]) + s(&self.indices[..]) + s(&self.meshlet_vertices[..]) + s(&self.meshlet_triangles[..]) + s(&self.meshlets[..]) + std::mem::size_of::<Self>()
    }
}

/// Cooked pieces by model path and piece number, shared by every build that
/// uses the same memo. Entries are weak: a piece is freed when the last
/// package that draws it goes.
#[derive(Default)]
pub struct PieceMemo(Mutex<HashMap<(String, u32, bool), Weak<SourcePiece>>>, Mutex<HashMap<(usize, bool), (Weak<SourcePiece>, Weak<SourcePiece>)>>);

impl PieceMemo {
    /// The cooked piece `index` of `model`. Cooks on the calling thread when
    /// no live copy exists; the lock is not held while cooking.
    pub fn get(&self, model: &Model, index: usize) -> Arc<SourcePiece> {
        self.get_as(model, index, false)
    }

    /// [`Self::get`] without the piece's vertex colour and UV sets 1 and 2,
    /// for a user that draws its base layer only.
    pub fn get_plain(&self, model: &Model, index: usize) -> Arc<SourcePiece> {
        self.get_as(model, index, true)
    }

    /// `piece` with UV sets 1 and 2 dropped and its vertex colour kept (every effect multiplies
    /// by the vertex colour; a mesh that holds only colours pays one word a vertex), or with
    /// nothing when the colour is the neutral 128 everywhere. Itself when that changes nothing.
    pub(crate) fn plain_of(&self, piece: &Arc<SourcePiece>) -> Arc<SourcePiece> {
        self.less_of(piece, true)
    }

    /// `piece` with UV set 2 dropped (it then equals set 1), for a material that does not
    /// read it. The piece itself when that changes nothing.
    pub(crate) fn trimmed_of(&self, piece: &Arc<SourcePiece>) -> Arc<SourcePiece> {
        self.less_of(piece, false)
    }

    fn less_of(&self, piece: &Arc<SourcePiece>, all: bool) -> Arc<SourcePiece> {
        if piece.ext.is_empty() || (!all && piece.ext.iter().all(|x| x.uv2 == x.uv1)) || (all && piece.ext.iter().zip(&piece.uv).all(|(x, uv)| x.uv1 == *uv && x.uv2 == *uv)) {
            return piece.clone();
        }
        // Keyed by address; the weak source tells a live entry from an address used again.
        let mut map = self.1.lock().unwrap_or_else(|e| e.into_inner());
        let key = (Arc::as_ptr(piece) as usize, all);
        if let Some(p) = map.get(&key).filter(|(src, _)| src.upgrade().is_some_and(|s| Arc::ptr_eq(&s, piece))).and_then(|(_, plain)| plain.upgrade()) {
            return p;
        }
        // Kept even when what is left changes nothing: a mesh with extras draws its second
        // layer (at colour 0.5 and UV set 0), a mesh without draws the base alone.
        let ext = if !all {
            piece.ext.iter().map(|x| VertexExtra { uv2: x.uv1, ..*x }).collect::<Vec<_>>()
        } else if piece.ext.iter().all(|x| x.color == [128; 4]) {
            Vec::new()
        } else {
            piece.ext.iter().zip(&piece.uv).map(|(x, uv)| VertexExtra { color: x.color, uv1: *uv, uv2: *uv, spare: 0 }).collect()
        };
        let plain = Arc::new(SourcePiece { ext, ..(**piece).clone() });
        map.retain(|_, (src, plain)| src.strong_count() > 0 && plain.strong_count() > 0);
        map.insert(key, (Arc::downgrade(piece), Arc::downgrade(&plain)));
        plain
    }

    fn get_as(&self, model: &Model, index: usize, plain: bool) -> Arc<SourcePiece> {
        let key = (model.path.clone(), index as u32, plain);
        if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).get(&key).and_then(Weak::upgrade) {
            return p;
        }
        let piece = &model.pieces[index];
        let cooked = Arc::new(SourcePiece::cook_ex(&piece.positions, &piece.normals, &piece.uvs, &piece.indices, if plain { PieceExtra::default() } else { PieceExtra { colors: &piece.colors, uv1: &piece.uv1, uv2: &piece.uv2 } }));
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = map.get(&key).and_then(Weak::upgrade) {
            return p;
        }
        map.insert(key, Arc::downgrade(&cooked));
        cooked
    }
}

/// The recipe of one generated mesh while it is being gathered: segments
/// per material, with the pieces they use.
#[derive(Default)]
pub(crate) struct BentBuilder {
    pub(crate) params: Vec<BendParams>,
    pub(crate) by_material: std::collections::BTreeMap<String, Vec<Segment>>,
    pub(crate) pieces: Vec<Arc<SourcePiece>>,
    ids: HashMap<usize, u32>,
}

impl BentBuilder {
    pub(crate) fn is_empty(&self) -> bool {
        self.by_material.is_empty()
    }

    pub(crate) fn add_params(&mut self, p: BendParams) -> u32 {
        self.params.push(p);
        self.params.len() as u32 - 1
    }

    /// Adds copy `k` of `piece` under `material`. Pieces with no triangle are left out.
    pub(crate) fn add(&mut self, material: &str, params: u32, piece: &Arc<SourcePiece>, k: u32) {
        if piece.lod_count == 0 {
            return;
        }
        let id = *self.ids.entry(Arc::as_ptr(piece) as usize).or_insert_with(|| {
            self.pieces.push(piece.clone());
            self.pieces.len() as u32 - 1
        });
        if !self.by_material.contains_key(material) {
            self.by_material.insert(material.to_string(), Vec::new());
        }
        self.by_material.get_mut(material).expect("just inserted").push(Segment { params, piece: id, k });
    }

    /// Splits off the materials `layered` does not name into a recipe of their
    /// own, their pieces with the vertex colour alone (no UV sets 1 and 2); `self`
    /// keeps the rest. The renderer takes those streams for every vertex of a
    /// mesh or for none, so one layered wall would make a whole cell of fences
    /// pay 24 bytes a vertex. None when the recipe has no such stream at all.
    pub(crate) fn split_plain(&mut self, layered: &dyn Fn(&str) -> u8, memo: &PieceMemo) -> Option<BentBuilder> {
        if self.pieces.iter().all(|p| p.ext.is_empty()) {
            return None;
        }
        let all = std::mem::take(&mut self.by_material);
        let pieces = std::mem::take(&mut self.pieces);
        self.ids.clear();
        let mut plain = BentBuilder { params: self.params.clone(), ..Default::default() };
        for (mat, segs) in all {
            let keep = layered(&mat);
            for s in segs {
                let p = &pieces[s.piece as usize];
                if keep == 2 {
                    self.add(&mat, s.params, p, s.k);
                } else if keep == 1 {
                    self.add(&mat, s.params, &memo.trimmed_of(p), s.k);
                } else {
                    plain.add(&mat, s.params, &memo.plain_of(p), s.k);
                }
            }
        }
        if self.pieces.iter().all(|p| p.ext.is_empty()) {
            // Nothing layered is left with a stream: one plain mesh again.
            for (mat, segs) in std::mem::take(&mut self.by_material) {
                for s in segs {
                    plain.add(&mat, s.params, &self.pieces[s.piece as usize].clone(), s.k);
                }
            }
            *self = plain;
            return None;
        }
        Some(plain).filter(|p| !p.is_empty())
    }

    /// The recipe with piece numbers mapped through `piece_id`, and its
    /// material names in submesh order.
    pub(crate) fn finish(&self, anchor: DVec3, piece_id: &mut dyn FnMut(&Arc<SourcePiece>) -> u32) -> (BentMesh, Vec<String>) {
        let ids: Vec<u32> = self.pieces.iter().map(piece_id).collect();
        let mut mesh = BentMesh { anchor: anchor.to_array(), params: self.params.clone(), ..Default::default() };
        for segs in self.by_material.values() {
            mesh.submeshes.push(segs.len() as u32);
            mesh.segments.extend(segs.iter().map(|s| Segment { piece: ids[s.piece as usize], ..*s }));
        }
        (mesh, self.by_material.keys().cloned().collect())
    }
}

/// The recipe of one generated mesh.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BentMesh {
    /// Vertex positions come out relative to this world point.
    pub anchor: [f64; 3],
    pub params: Vec<BendParams>,
    /// Submesh after submesh.
    pub segments: Vec<Segment>,
    /// Segments in each submesh.
    pub submeshes: Vec<u32>,
    /// Per submesh, the bounds `expand` measures from the bent vertices: middle
    /// relative to `anchor`, radius ([`BentMesh::measure`]). Kept with the recipe
    /// so drawing from the straight pieces culls and picks LODs with the same
    /// sphere as the expanded mesh, without bending a vertex at load.
    pub bounds: Vec<[f32; 4]>,
}

/// A meshlet being filled while expanding.
struct Open {
    vertex_offset: u32,
    triangle_offset: u32,
    vertices: u32,
    triangles: u32,
}

impl BentMesh {
    /// Memory the recipe holds, bytes.
    pub fn bytes(&self) -> usize {
        use std::mem::size_of_val as s;
        s(&self.params[..]) + s(&self.segments[..]) + s(&self.submeshes[..]) + s(&self.bounds[..]) + std::mem::size_of::<Self>()
    }

    /// Vertices the expanded mesh has.
    pub fn vertex_count(&self, pieces: &[Arc<SourcePiece>]) -> usize {
        self.segments.iter().map(|s| pieces[s.piece as usize].pos.len()).sum()
    }

    /// The bounding sphere of every submesh as [`BentMesh::expand`] measures it
    /// (the same 32-bit positions and order of operations, so the same bits):
    /// the middle of the box of the bent vertices relative to `anchor`, and the
    /// largest distance from it. Bends every vertex: for the package build only.
    pub fn measure(&self, pieces: &[Arc<SourcePiece>]) -> Vec<[f32; 4]> {
        let anchor = DVec3::from(self.anchor);
        let mut out = Vec::with_capacity(self.submeshes.len());
        let mut cache = BendCache::new();
        let mut pos: Vec<Vec3> = Vec::new();
        let mut first = 0usize;
        for &count in &self.submeshes {
            let segs = &self.segments[first..first + count as usize];
            first += count as usize;
            pos.clear();
            for s in segs {
                let (p, piece) = (&self.params[s.params as usize], &pieces[s.piece as usize]);
                cache.clear();
                pos.extend((0..piece.pos.len()).map(|i| (cache.bend(p, s.k, piece.pos[i], piece.nrm[i]).0 - anchor).as_vec3()));
            }
            let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for v in &pos {
                lo = lo.min(*v);
                hi = hi.max(*v);
            }
            let center = (lo + hi) * 0.5;
            let radius = pos.iter().map(|v| v.distance_squared(center)).fold(0.0f32, f32::max).sqrt();
            out.push([center.x, center.y, center.z, radius]);
        }
        out
    }

    /// Builds the mesh into `out`, replacing what it held (its buffers are
    /// reused). Takes about 50 ns a vertex; call it from a job.
    pub fn expand(&self, pieces: &[Arc<SourcePiece>], out: &mut CookedMesh) {
        wts_trace::span!("bent expand");
        out.vertices.clear();
        out.indices.clear();
        out.meshlet_vertices.clear();
        out.meshlet_triangles.clear();
        out.meshlets.clear();
        out.submeshes.clear();
        out.extras.clear();
        // The renderer takes extras for every vertex of a mesh or for none. Each submesh
        // packs them in the smallest form that holds what its pieces have: 1 colour only,
        // 2 colour and UV set 1, 3 all.
        let extras = self.segments.iter().any(|s| !pieces[s.piece as usize].ext.is_empty());
        out.extras_subs.clear();
        // Per submesh: where each piece's shared extras start (in words), in first-use order.
        let mut shared: HashMap<u32, u32> = HashMap::new();
        let mut order: Vec<u32> = Vec::new();
        let mut words: Vec<u32> = Vec::new();
        let mut ranks: Vec<u8> = if extras { vec![u8::MAX; pieces.len()] } else { Vec::new() };
        out.min = [f32::MAX; 3];
        out.max = [f32::MIN; 3];
        let anchor = DVec3::from(self.anchor);
        let mut cache = BendCache::new();
        let mut bases: Vec<u32> = Vec::new();
        let mut first = 0usize;
        for (si, &count) in self.submeshes.iter().enumerate() {
            let segs = &self.segments[first..first + count as usize];
            first += count as usize;
            let vertex_base = out.vertices.len();
            bases.clear();
            let mut rank = 1u8;
            for s in segs.iter().filter(|_| extras) {
                let r = &mut ranks[s.piece as usize];
                if *r == u8::MAX {
                    *r = pieces[s.piece as usize].ext_rank();
                }
                rank = rank.max(*r);
            }
            // A piece used more than once keeps one copy of its extras behind an index word
            // per vertex, when that is smaller.
            let w = wts_cook::mesh::extras_words(u32::from(rank));
            let (mut total, mut unique) = (0u32, 0u32);
            shared.clear();
            order.clear();
            for s in segs.iter().filter(|_| extras) {
                let n = pieces[s.piece as usize].uv.len() as u32;
                total += n;
                shared.entry(s.piece).or_insert_with(|| {
                    order.push(s.piece);
                    unique += n * w;
                    unique - n * w
                });
            }
            let table = total.div_ceil(6) * 6;
            let indexed = table + unique < total * w;
            if extras {
                out.extras_subs.push([u32::from(rank) | if indexed { EXTRAS_INDEXED } else { 0 }, out.extras.len() as u32]);
            }
            let put = |words: &mut Vec<u32>, piece: &SourcePiece| {
                for i in 0..piece.uv.len() {
                    let x = piece.ext.get(i).copied().unwrap_or(VertexExtra { color: [128; 4], uv1: piece.uv[i], uv2: piece.uv[i], spare: 0 });
                    words.push(u32::from_le_bytes(x.color));
                    if rank >= 2 {
                        words.extend([x.uv1[0].to_bits(), x.uv1[1].to_bits()]);
                    }
                    if rank == 3 {
                        words.extend([x.uv2[0].to_bits(), x.uv2[1].to_bits(), 0]);
                    }
                }
            };
            for s in segs {
                let (p, piece) = (&self.params[s.params as usize], &pieces[s.piece as usize]);
                bases.push((out.vertices.len() - vertex_base) as u32);
                cache.clear();
                out.vertices.extend((0..piece.pos.len()).map(|i| {
                    let (world, n) = cache.bend(p, s.k, piece.pos[i], piece.nrm[i]);
                    Vertex { pos: (world - anchor).as_vec3().to_array(), normal: oct_encode(n.as_vec3().to_array()), uv: piece.uv[i] }
                }));
                if indexed {
                    let at = table + shared[&s.piece];
                    words.extend((0..piece.uv.len() as u32).map(|i| at + i * w));
                } else if extras {
                    put(&mut words, piece);
                }
            }
            if indexed {
                words.resize(table as usize, 0);
                for p in &order {
                    put(&mut words, &pieces[*p as usize]);
                }
            }
            if !words.is_empty() {
                // Each submesh starts on a new 24-byte row.
                words.resize(words.len().div_ceil(6) * 6, 0);
                out.extras.extend_from_slice(bytemuck::cast_slice(&words));
                words.clear();
            }
            let verts = &out.vertices[vertex_base..];
            let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for v in verts {
                lo = lo.min(Vec3::from(v.pos));
                hi = hi.max(Vec3::from(v.pos));
            }
            let center = (lo + hi) * 0.5;
            let radius = verts.iter().map(|v| Vec3::from(v.pos).distance_squared(center)).fold(0.0f32, f32::max).sqrt();
            out.min = Vec3::from(out.min).min(lo).to_array();
            out.max = Vec3::from(out.max).max(hi).to_array();
            let mut sub = Submesh { material: si as u32, part: 0, vertex_base: vertex_base as u32, vertex_count: verts.len() as u32, center: center.to_array(), radius, ..Default::default() };
            // A LOD is kept while it is at least a fifth smaller than the one before (the cooker's rule).
            let size = |l: usize| -> usize { segs.iter().map(|s| &*pieces[s.piece as usize]).map(|p: &SourcePiece| p.lods[l.min(p.lod_count as usize - 1)].index_count as usize).sum() };
            let mut lod_count = 1;
            while lod_count < MAX_LODS && segs.iter().any(|s| pieces[s.piece as usize].lod_count as usize > lod_count) && size(lod_count) * 5 <= size(lod_count - 1) * 4 {
                lod_count += 1;
            }
            sub.lod_count = lod_count as u32;
            for l in 0..lod_count {
                let (first_index, first_meshlet) = (out.indices.len() as u32, out.meshlets.len() as u32);
                let mut error = 0.0f32;
                let mut open: Option<Open> = None;
                for (s, &base) in segs.iter().zip(&bases) {
                    let piece = &*pieces[s.piece as usize];
                    let lod = piece.lods[l.min(piece.lod_count as usize - 1)];
                    error = error.max(lod.error);
                    out.indices.extend(piece.indices[lod.first_index as usize..][..lod.index_count as usize].iter().map(|i| i + base));
                    for m in &piece.meshlets[lod.first_meshlet as usize..][..lod.meshlet_count as usize] {
                        let (nv, nt) = (m[2] & 0xff, m[2] >> 8);
                        let fits = open.as_ref().is_some_and(|o| (o.vertices + nv) as usize <= MESHLET_VERTICES && (o.triangles + nt) as usize <= MESHLET_TRIANGLES);
                        if !fits {
                            if let Some(o) = open.take() {
                                close(out, vertex_base, &o);
                            }
                            open = Some(Open { vertex_offset: out.meshlet_vertices.len() as u32, triangle_offset: out.meshlet_triangles.len() as u32, vertices: 0, triangles: 0 });
                        }
                        let o = open.as_mut().expect("an open meshlet");
                        let shift = o.vertices * 0x01_0101;
                        out.meshlet_vertices.extend(piece.meshlet_vertices[m[0] as usize..][..nv as usize].iter().map(|v| v + base));
                        out.meshlet_triangles.extend(piece.meshlet_triangles[m[1] as usize..][..nt as usize].iter().map(|t| t + shift));
                        o.vertices += nv;
                        o.triangles += nt;
                    }
                }
                if let Some(o) = open.take() {
                    close(out, vertex_base, &o);
                }
                sub.lods[l] = Lod { first_index, index_count: out.indices.len() as u32 - first_index, first_meshlet, meshlet_count: out.meshlets.len() as u32 - first_meshlet, error, _pad: [0; 3] };
            }
            out.submeshes.push(sub);
        }
    }
}

/// Ends a meshlet: bounding sphere and normal cone from the bent positions.
/// The cone follows meshoptimizer's convention: a cutoff of 1 means "never
/// cull by the cone".
fn close(out: &mut CookedMesh, vertex_base: usize, o: &Open) {
    let mv = &out.meshlet_vertices[o.vertex_offset as usize..][..o.vertices as usize];
    let pos = |local: u32| Vec3::from(out.vertices[vertex_base + mv[local as usize] as usize].pos);
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for i in 0..o.vertices {
        lo = lo.min(pos(i));
        hi = hi.max(pos(i));
    }
    let center = (lo + hi) * 0.5;
    let radius = (0..o.vertices).map(|i| pos(i).distance_squared(center)).fold(0.0f32, f32::max).sqrt();
    let tris = &out.meshlet_triangles[o.triangle_offset as usize..][..o.triangles as usize];
    let normal = |t: u32| {
        let (a, b, c) = (pos(t & 0xff), pos((t >> 8) & 0xff), pos((t >> 16) & 0xff));
        (b - a).cross(c - a).normalize_or_zero()
    };
    let axis = tris.iter().map(|t| normal(*t)).sum::<Vec3>().normalize_or_zero();
    let min_dot = tris.iter().map(|t| normal(*t)).filter(|n| *n != Vec3::ZERO).map(|n| n.dot(axis)).fold(1.0f32, f32::min);
    let cone_cutoff = if axis == Vec3::ZERO || min_dot <= 0.1 { 1.0 } else { (1.0 - min_dot * min_dot).sqrt() };
    out.meshlets.push(GpuMeshlet {
        vertex_offset: o.vertex_offset,
        triangle_offset: o.triangle_offset,
        counts: o.vertices | o.triangles << 8,
        _pad: 0,
        center: center.to_array(),
        radius,
        cone_axis: axis.to_array(),
        cone_cutoff,
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn line_runs_straight_between_its_ends() {
        let c = super::CurveRec::line([0.0, 1.0, 0.0], [10.0, 1.0, 20.0]);
        let (mid, dir) = c.at(0.5);
        assert!(mid.distance(glam::DVec3::new(5.0, 1.0, 10.0)) < 1e-9);
        assert!(dir.normalize().distance(glam::DVec3::new(10.0, 0.0, 20.0).normalize()) < 1e-9);
        assert!(c.at(1.0).0.distance(glam::DVec3::new(10.0, 1.0, 20.0)) < 1e-9);
    }

    /// item-collision-and-curves 14.1 [code]: item flag bit 21 does not evaluate the cubic; every point is the straight
    /// lerp between the two nodes and the heading is the chord. Barstow item 53d0a588...: its end node faces a quarter
    /// turn off the chord (the next leg), and the old `forward x L` control legs swung it across the road.
    #[test]
    fn s14_1_linear_path_is_the_straight_lerp() {
        use wts_formats::map::{Node, primitives::Coord};
        let c = |v: f64| Coord::from_f64(v).unwrap();
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let a = Node { position: [c(-95818.93), c(23.9), c(12553.91)], rotation: [1.0, 0.0, 0.0, 0.0], ..Default::default() };
        let b = Node { position: [c(-95866.06), c(24.0), c(12576.11)], rotation: [h, 0.0, h, 0.0], ..Default::default() };
        let (pa, pb) = (glam::DVec3::from(wts_formats::map::kdop::node_position(&a)), glam::DVec3::from(wts_formats::map::kdop::node_position(&b)));
        let line = super::CurveRec::from_nodes_straight(&a, &b, 52.0625);
        for k in 0..=20 {
            let t = f64::from(k) / 20.0;
            let (p, d) = line.at(t);
            assert!(p.distance(pa + (pb - pa) * t) < 1e-6, "t {t}");
            assert!(d.normalize().distance((pb - pa).normalize()) < 1e-9, "heading at {t}");
        }
        // Without the flag the end heading bends the path off the chord.
        let bent = super::CurveRec::from_nodes_len(&a, &b, 52.0625, 1.0);
        let (p, _) = bent.at(0.75);
        assert!(p.distance(pa + (pb - pa) * 0.75) > 5.0);
    }

    /// 14.1 item 3: exactly t = 0 and t = 1 take the node forwards, every other t the chord.
    #[test]
    fn s14_1_straight_ends_take_the_node_forwards() {
        use wts_formats::map::{Node, primitives::Coord};
        let c = |v: f64| Coord::from_f64(v).unwrap();
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let a = Node { position: [c(0.0), c(0.0), c(0.0)], rotation: [1.0, 0.0, 0.0, 0.0], ..Default::default() };
        let b = Node { position: [c(30.0), c(0.0), c(-40.0)], rotation: [h, 0.0, h, 0.0], ..Default::default() };
        let line = super::CurveRec::from_nodes_straight(&a, &b, 50.0);
        assert!(line.is_straight());
        let chord = (DVec3::from(node_position(&b)) - DVec3::from(node_position(&a))).normalize();
        let fa = DVec3::from(node_forward(&a));
        let fb = DVec3::from(node_forward(&b));
        assert!((line.frame(0.0).3 - fa).length() < 1e-6);
        assert!((line.frame(1.0).3 - fb).length() < 1e-6);
        assert!((line.frame(0.5).3 - chord).length() < 1e-9);
        assert!((line.frame(1e-9).3 - chord).length() < 1e-6);
    }

    /// 14.1 item 2: the start and end offsets go into the end points before the lerp.
    #[test]
    fn s14_1_offsets_move_the_end_points() {
        let mut line = super::CurveRec::line([0.0, 0.0, 0.0], [0.0, 0.0, -100.0]);
        line.f0 = [0.0, 0.0, -1.0];
        line.f1 = [0.0, 0.0, -1.0];
        let moved = line.with_end_offsets([2.0, 1.0], [-4.0, 3.0]);
        // Heading north (-Z): right is +X.
        assert!(DVec3::from(moved.p0).distance(DVec3::new(2.0, 1.0, 0.0)) < 1e-9);
        assert!(DVec3::from(moved.p1).distance(DVec3::new(-4.0, 3.0, -100.0)) < 1e-9);
        let (mid, ..) = moved.frame(0.5);
        assert!(mid.distance(DVec3::new(-1.0, 2.0, -50.0)) < 1e-9);
    }

    /// roads-complete R2.2: Hermite slopes are `forward x L x factor x 3`; 1.0 (bit 21) triples the 0.33333334 slope.
    #[test]
    fn r2_2_curve_slopes_follow_item_length_and_factor() {
        let mut a = wts_formats::map::Node::default();
        a.rotation = [1.0, 0.0, 0.0, 0.0];
        let b = a.clone();
        let c = super::CurveRec::from_nodes_len(&a, &b, 50.875, crate::item_curve::tangent_factor(0));
        assert!((c.m0[2] + 50.875 * 0.33333334 * 3.0).abs() < 1e-4, "{:?}", c.m0);
        let l = super::CurveRec::from_nodes_len(&a, &b, 50.875, crate::item_curve::tangent_factor(crate::item_curve::STRAIGHT));
        assert!((l.m0[2] + 50.875 * 3.0).abs() < 1e-9, "{:?}", l.m0);
    }

    /// Spec road-node-roll 4: at roll 12 degrees a point 10 m to the low side is 2.08 m lower and 9.78 m out; the
    /// roll eases by 3t^2 - 2t^3 and is flat at both nodes; a road's up stays unrolled.
    #[test]
    fn road_roll_follows_the_spec_numbers() {
        let mut c = super::CurveRec::line([0.0, 0.0, 0.0], [0.0, 0.0, -100.0]);
        (c.r0, c.r1) = ((-12.0_f64).to_radians(), (-12.0_f64).to_radians());
        let (p, right, up, _) = c.frame_road(0.5);
        let w = p + right * 10.0;
        assert!((w.y + 2.079).abs() < 0.01, "{}", w.y);
        assert!((w.x - 9.781).abs() < 0.01, "{}", w.x);
        assert!(up.distance(glam::DVec3::Y) < 1e-9);
        (c.r0, c.r1) = (0.0, 0.1);
        let at = |t: f64| c.frame_road(t).1.y;
        assert!((at(0.5) - (0.05_f64).sin()).abs() < 1e-9);
        assert!(at(0.0).abs() < 1e-12 && (at(1.0) - 0.1_f64.sin()).abs() < 1e-9);
    }

    use super::*;

    /// A 2 m long strip of two quads, 1 m wide, facing up, running toward -Z.
    fn strip() -> SourcePiece {
        let pos = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, -1.0], [0.0, 0.0, -2.0], [1.0, 0.0, -2.0]];
        let nrm = vec![[0.0, 1.0, 0.0]; 6];
        let uv = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0], [0.0, 2.0], [1.0, 2.0]];
        SourcePiece::cook(&pos, &nrm, &uv, &[0, 1, 2, 1, 3, 2, 2, 3, 4, 3, 5, 4])
    }

    /// Spec road-node-roll 3.2: `frame_road` is the road-rules `RoadCurve` (a point d along the rolled right axis and h up
    /// is `RoadCurve::place`), on a bent, pitched, rolled curve.
    #[test]
    fn frame_road_is_the_road_rules_curve() {
        let mut c = CurveRec::line([0.0, 0.0, 0.0], [30.0, 4.0, -80.0]);
        c.m0 = [0.0, 0.0, -90.0];
        c.m1 = [20.0, 5.0, -70.0];
        (c.r0, c.r1) = (0.05, -0.12);
        let rc = RoadCurve { p0: DVec3::from(c.p0), p1: DVec3::from(c.p1), t0: DVec3::from(c.m0) / 3.0, t1: DVec3::from(c.m1) / 3.0, r0: c.r0, r1: c.r1 };
        for t in [0.0, 0.25, 0.6, 1.0] {
            let (p, right, up, _) = c.frame_road(t);
            let _ = up;
            let w = p + right * 7.5 + DVec3::Y * 1.25;
            assert!(w.distance(rc.place(t, 7.5, 1.25)) < 1e-9, "t {t}");
        }
    }

    /// Spec road-node-roll 3.1 and item-collision-and-curves 6: the canal's nodes roll -12 degrees (right edge down); its lip (L 12.8 m, y 10.14 m
    /// in model units times 1.5) must land at 7.26 m instead of 10.14 m.
    #[test]
    fn roll_lowers_the_canal_lip() {
        let mut c = CurveRec::line([0.0, 0.0, 0.0], [0.0, 0.0, -10.0]);
        c.r0 = -12f64.to_radians();
        c.r1 = c.r0;
        let (_, right, up, _) = c.frame(0.5);
        let lip = right * 12.8 + up * 10.14;
        assert!((lip.y - 7.26).abs() < 0.03, "{}", lip.y);
        assert!((lip.x - 14.5).abs() < 0.2, "{}", lip.x);
        // Reversing the curve (the back copy) keeps the same physical tilt: the up vector tilts the other way round the other side.
        let (_, rb, ub, _) = c.reversed().frame(0.5);
        let lip_b = rb * -12.8 + ub * 10.14;
        assert!((lip_b.y - 7.26).abs() < 0.03, "{}", lip_b.y);
    }

    fn straight(len: f64) -> CurveRec {
        CurveRec { p0: [100.0, 5.0, 0.0], m0: [0.0, 0.0, -len], p1: [100.0, 5.0, -len], m1: [0.0, 0.0, -len], r0: 0.0, r1: 0.0, f0: [0.0; 3], f1: [0.0; 3] }
    }

    /// A piece with colour and a second UV set keeps them through the bend, at
    /// its vertex numbers; a piece without them in the same mesh gets the
    /// cooker's stand-ins, and a mesh of plain pieces gets no extras at all.
    #[test]
    fn colour_and_uv_sets_follow_the_vertices() {
        wts_trace::init("test");
        let plain = Arc::new(strip());
        let (pos, nrm, uv, idx) = (plain.pos.clone(), plain.nrm.clone(), plain.uv.clone(), [0, 1, 2, 1, 3, 2, 2, 3, 4, 3, 5, 4]);
        let colors: Vec<[u8; 4]> = (0..6).map(|i| [i as u8 * 10, 1, 2, 255]).collect();
        let uv1: Vec<[f32; 2]> = (0..6).map(|i| [i as f32, 7.0]).collect();
        let tinted = Arc::new(SourcePiece::cook_ex(&pos, &nrm, &uv, &idx, PieceExtra { colors: &colors, uv1: &uv1, uv2: &[] }));
        assert!(plain.ext.is_empty());
        assert_eq!(tinted.ext.len(), 6);
        let params = BendParams { kind: KIND_TEMPLATE_RIGHT, copies: 2, z_hi: 0.0, div: 2.0, offset: 3.0, curve: straight(4.0), ..Default::default() };
        let mut b = BentBuilder::default();
        let id = b.add_params(params);
        b.add("/m/a.mat", id, &plain, 0);
        b.add("/m/a.mat", id, &tinted, 1);
        let pieces = [plain.clone(), tinted.clone()];
        let (mesh, _) = b.finish(DVec3::new(100.0, 5.0, 0.0), &mut |p| pieces.iter().position(|q| Arc::ptr_eq(p, q)).unwrap() as u32);
        let mut out = CookedMesh::default();
        mesh.expand(&pieces, &mut out);
        // UV set 2 equals set 1 here, so the packed form 2 holds it: 3 words a vertex.
        assert_eq!((out.vertices.len(), out.extras.len(), &out.extras_subs[..]), (12, 6, &[[2u32, 0]][..]));
        let w: &[u32] = bytemuck::cast_slice(&out.extras);
        for i in 0..6 {
            assert_eq!((w[3 * i].to_le_bytes(), [f32::from_bits(w[3 * i + 1]), f32::from_bits(w[3 * i + 2])]), ([128; 4], uv[i]));
            assert_eq!((w[18 + 3 * i].to_le_bytes(), [f32::from_bits(w[18 + 3 * i + 1]), f32::from_bits(w[18 + 3 * i + 2])]), (colors[i], uv1[i]));
        }
        // A colour alone takes one word a vertex; a third UV set keeps the full rows.
        let only = Arc::new(SourcePiece::cook_ex(&pos, &nrm, &uv, &idx, PieceExtra { colors: &colors, uv1: &[], uv2: &[] }));
        let mut b = BentBuilder::default();
        let id = b.add_params(params);
        b.add("/m/a.mat", id, &only, 0);
        let (mesh, _) = b.finish(DVec3::new(100.0, 5.0, 0.0), &mut |_| 0);
        mesh.expand(&[only], &mut out);
        assert_eq!((out.extras.len(), &out.extras_subs[..]), (1, &[[1u32, 0]][..]));
        assert_eq!(bytemuck::cast_slice::<_, u32>(&out.extras)[5].to_le_bytes(), colors[5]);
        let full = Arc::new(SourcePiece::cook_ex(&pos, &nrm, &uv, &idx, PieceExtra { colors: &colors, uv1: &uv1, uv2: &uv }));
        let mut b = BentBuilder::default();
        let id = b.add_params(params);
        b.add("/m/a.mat", id, &full, 0);
        let (mesh, _) = b.finish(DVec3::new(100.0, 5.0, 0.0), &mut |_| 0);
        mesh.expand(&[full.clone()], &mut out);
        assert_eq!((out.extras.len(), &out.extras_subs[..], out.extras[2].uv2), (6, &[[3u32, 0]][..], uv[2]));
        // Two copies of it share one set of extras: 12 index words (2 rows), then 6 rows.
        let mut b = BentBuilder::default();
        let id = b.add_params(params);
        b.add("/m/a.mat", id, &full, 0);
        b.add("/m/a.mat", id, &full, 1);
        let (mesh, _) = b.finish(DVec3::new(100.0, 5.0, 0.0), &mut |_| 0);
        mesh.expand(&[full.clone()], &mut out);
        assert_eq!((out.vertices.len(), out.extras.len(), &out.extras_subs[..]), (12, 8, &[[3 | EXTRAS_INDEXED, 0]][..]));
        let w: &[u32] = bytemuck::cast_slice(&out.extras);
        assert_eq!((w[0], w[5], w[6], w[11]), (12, 42, 12, 42));
        assert_eq!((out.extras[2 + 5].color, out.extras[2 + 5].uv1, out.extras[2 + 5].uv2), (colors[5], uv1[5], uv[5]));
        // A material that does not read UV set 2 gets the piece without it.
        let memo = PieceMemo::default();
        let cut = memo.trimmed_of(&full);
        assert_eq!((full.ext_rank(), cut.ext_rank(), cut.ext[2].uv2), (3, 2, uv1[2]));
        assert!(Arc::ptr_eq(&cut, &memo.trimmed_of(&full)) && Arc::ptr_eq(&tinted, &memo.trimmed_of(&tinted)));
        // A material that reads no other UV set still gets the vertex colour, one word a vertex.
        let col = memo.plain_of(&full);
        assert_eq!((col.ext_rank(), col.ext[5].color, col.ext[5].uv1, col.ext[5].uv2), (1, colors[5], uv[5], uv[5]));
        let grey = Arc::new(SourcePiece::cook_ex(&pos, &nrm, &uv, &idx, PieceExtra { colors: &[], uv1: &uv1, uv2: &[] }));
        assert!(!grey.ext.is_empty() && memo.plain_of(&grey).ext.is_empty());
        let mut b = BentBuilder::default();
        let id = b.add_params(params);
        b.add("/m/a.mat", id, &plain, 0);
        let (mesh, _) = b.finish(DVec3::new(100.0, 5.0, 0.0), &mut |_| 0);
        mesh.expand(&[plain], &mut out);
        assert_eq!((out.vertices.len(), out.extras.len(), out.extras_subs.len()), (6, 0, 0));
    }

    #[test]
    fn copies_follow_the_curve_and_share_one_piece() {
        wts_trace::init("test");
        let piece = Arc::new(strip());
        assert_eq!((piece.lod_count, piece.meshlets.len()), (1, 1));
        let params = BendParams { kind: KIND_TEMPLATE_RIGHT, copies: 40, z_hi: 0.0, div: 2.0, offset: 3.0, curve: straight(80.0), ..Default::default() };
        let mut b = BentBuilder::default();
        let id = b.add_params(params);
        for k in 0..40 {
            b.add("/m/road.mat", id, &piece, k);
        }
        let (mesh, names) = b.finish(DVec3::new(100.0, 5.0, 0.0), &mut |_| 0);
        assert_eq!(names, ["/m/road.mat"]);
        let mut out = CookedMesh::default();
        mesh.expand(&[piece.clone()], &mut out);
        assert_eq!((out.vertices.len(), out.indices.len(), out.submeshes.len()), (240, 480, 1));
        // The road runs toward -Z, so right is +X: the strip spans x 3..4 and z 0..-80.
        assert!((out.min[0] - 3.0).abs() < 1e-4 && (out.max[0] - 4.0).abs() < 1e-4, "{:?} {:?}", out.min, out.max);
        assert!((out.min[2] + 80.0).abs() < 1e-3 && out.max[2].abs() < 1e-4);
        // Ten copies fit one meshlet (60 of 64 vertices), so 40 copies make 4.
        assert_eq!(out.meshlets.len(), 4);
        let s = out.submeshes[0];
        assert_eq!((s.lod_count, s.lods[0].index_count, s.lods[0].meshlet_count, s.vertex_count), (1, 480, 4, 240));
        let mut seen = 0;
        for m in &out.meshlets {
            let (nv, nt) = (m.counts & 0xff, m.counts >> 8);
            assert_eq!((nv, nt), (60, 40));
            for t in &out.meshlet_triangles[m.triangle_offset as usize..][..nt as usize] {
                assert!([t & 0xff, (t >> 8) & 0xff, (t >> 16) & 0xff].iter().all(|v| *v < nv));
            }
            // A flat strip facing up: a tight cone around +Y, and the sphere holds its vertices.
            assert!(m.cone_axis[1] > 0.99 && m.cone_cutoff < 0.01, "{m:?}");
            for v in &out.meshlet_vertices[m.vertex_offset as usize..][..nv as usize] {
                assert!(Vec3::from(out.vertices[*v as usize].pos).distance(Vec3::from(m.center)) <= m.radius + 1e-3);
            }
            seen += nt;
        }
        assert_eq!(seen * 3, s.lods[0].index_count);
        // Expanding again into the same buffers gives the same mesh.
        let before: Vec<u8> = bytemuck::cast_slice(&out.vertices).to_vec();
        mesh.expand(&[piece], &mut out);
        assert_eq!(before, bytemuck::cast_slice::<_, u8>(&out.vertices));
    }

    #[test]
    fn left_template_is_turned_half_round() {
        let p = BendParams { kind: KIND_TEMPLATE_LEFT, copies: 1, z_hi: 0.0, div: 2.0, offset: 3.0, curve: straight(2.0), ..Default::default() };
        let (w, n) = p.bend(0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        // The model's start lies at the curve's end, 4 m left of it.
        assert!((w - DVec3::new(96.0, 5.0, -2.0)).length() < 1e-9, "{w:?}");
        assert!((n - DVec3::Y).length() < 1e-9);
    }
}

static CACHE_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Test hook: with `false`, every vertex computes its own frame (the way `bend` always did), so a test can
/// compare the bytes of an expansion with and without [`BendCache`].
pub fn set_frame_cache(on: bool) {
    CACHE_OFF.store(!on, std::sync::atomic::Ordering::Relaxed);
}
