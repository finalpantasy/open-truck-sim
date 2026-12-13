//! Recipes laid out for bending on the GPU (`wts fly --gpu-bend`).
//!
//! [`crate::bent::BentMesh::expand`] bends every vertex of every copy on the
//! CPU. Its math is per vertex and needs nothing but the vertex, the copy
//! number and the curve (it does not subdivide: a piece's own vertices are the
//! only ones that follow the curve), so a vertex stage can do the same work.
//! [`SectorPackage::gpu_bent`] gives what that stage needs:
//!
//! - one mesh holding every model piece of the package once, not bent, one
//!   submesh per piece (shared by all its copies and curves);
//! - per recipe mesh a center and its curves ([`GpuCurve`]: the curve
//!   relative to that center in 32-bit, and the numbers of `BendParams`);
//! - per submesh of a recipe (one material) a [`GpuBentGroup`]: its bounds,
//!   and the LOD steps `expand` would have given the bent submesh;
//! - per piece in a group a [`GpuBentDraw`] with a list of its copies, 4
//!   bytes each (which curve, which copy), kept at the end of the piece
//!   mesh's meshlet-vertex list. The renderer draws it instanced: the
//!   instance number picks the list entry.
//!
//! No bent vertex is built here. The bounds are not measured from bent
//! vertices either: a curve lies inside the hull of its four Bezier points,
//! and a vertex sits at most the piece's cross-section away from the curve.

use glam::{DVec3, Vec3};
use wts_cook::mesh::{MESHLET_TRIANGLES, MESHLET_VERTICES, oct_encode};
use wts_cook::{CookedMesh, GpuMeshlet, Lod, MAX_LODS, Submesh, Vertex};

use crate::bent::{BendParams, KIND_CURVE, SourcePiece};
use crate::sector::{SectorPackage, StoredMesh};

/// A copy-list entry keeps the copy number in 12 bits and the curve's number
/// within its mesh in 20.
pub const MAX_COPIES: u32 = 1 << 12;
pub const MAX_CURVES: usize = 1 << 20;
/// Centers are rounded to this grid (1/64 m), so their 32-bit positions are
/// exact anywhere in a sector.
const GRID: f64 = 64.0;

/// One use of a model on one curve, as the vertex stage reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuCurve {
    /// The curve's start relative to its mesh's center.
    pub q0: [f32; 3],
    /// End minus start.
    pub d: [f32; 3],
    /// Tangents at the start and the end.
    pub m0: [f32; 3],
    pub m1: [f32; 3],
    /// `KIND_*` of `bent.rs`.
    pub kind: u32,
    pub copies: u32,
    /// The part of the curve one copy covers, times `copies` (1 when the
    /// copies touch). Templates: 1.
    pub cover_copies: f32,
    pub z_hi: f32,
    pub div: f32,
    pub scale: f32,
    pub offset: f32,
    pub start_off: [f32; 2],
    pub end_off: [f32; 2],
    /// Roll at the start and the end (radians).
    pub roll: [f32; 2],
}

/// One recipe mesh: the point its curves are relative to, and its curves.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuBentMesh {
    /// Relative to the sector origin. Exact in 32-bit.
    pub center: [f32; 3],
    /// Into [`GpuBent::curves`]; a copy-list entry counts from here.
    pub first_curve: u32,
    pub curve_count: u32,
}

/// One submesh of a recipe mesh (one material): what its draws share.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuBentGroup {
    /// Into [`GpuBent::meshes`].
    pub mesh: u32,
    /// Into the package's materials.
    pub material: u32,
    /// Middle of the group's curves, relative to the sector origin. Exact in 32-bit.
    pub center: [f32; 3],
    /// Every bent vertex of the group is within this of `center`.
    pub radius: f32,
    /// The package draw this group stands for (into `SectorPackage::draws`). Groups come in
    /// that order, so a renderer can keep the package's draw order: where two coplanar
    /// layers tie in depth, the later draw wins, the same one as on the CPU path.
    pub draw: u32,
}

/// The copies of one piece in one group.
#[derive(Debug, Clone, Copy, Default)]
pub struct GpuBentDraw {
    /// Into [`GpuBent::groups`].
    pub group: u32,
    /// Submesh of [`GpuBent::pieces`].
    pub piece: u32,
    /// First entry of its copy list in `pieces.meshlet_vertices`, and how many.
    pub first_copy: u32,
    pub copies: u32,
    /// Copies of one meshlet that fit one mesh-shader group (1..=31).
    pub batch: u32,
    /// The piece's LODs at the steps of the whole submesh, as `expand` picks
    /// them: ranges inside the piece mesh, errors of the submesh.
    pub lod_count: u32,
    pub lods: [Lod; MAX_LODS],
}

/// A package's recipes for the GPU.
#[derive(Debug, Default)]
pub struct GpuBent {
    /// Every piece once, straight, then the copy lists. Empty when the package has no recipe.
    pub pieces: CookedMesh,
    pub meshes: Vec<GpuBentMesh>,
    pub curves: Vec<GpuCurve>,
    pub groups: Vec<GpuBentGroup>,
    pub draws: Vec<GpuBentDraw>,
    /// Per generated mesh: drawn through `draws` (no `decode_mesh` needed).
    pub on_gpu: Vec<bool>,
    /// Copies drawn, all draws together.
    pub copies: u64,
    /// Vertices the CPU path would have built for the same meshes.
    pub bent_vertices: u64,
}

/// What a draw needs to know about a piece.
#[derive(Clone, Copy, Default)]
struct PieceInfo {
    /// Submesh in the piece mesh.
    submesh: u32,
    /// x range and largest |y| of its vertices.
    x: [f32; 2],
    y_abs: f32,
    batch: u32,
    lod_count: u32,
    lods: [Lod; MAX_LODS],
}

/// A curve's place for the bounds: middle of its Bezier hull relative to the
/// mesh center, and how far the curve gets from it.
#[derive(Clone, Copy)]
struct Reach {
    mid: Vec3,
    reach: f32,
}

fn grid(p: DVec3) -> Vec3 {
    ((p * GRID).round() / GRID).as_vec3()
}

impl SectorPackage {
    /// The package's recipe meshes for bending on the GPU. Runs on a job:
    /// it copies the pieces (once each) and walks the 12-byte copy records.
    pub fn gpu_bent(&self) -> GpuBent {
        wts_trace::span!("gpu bent");
        let mut out = GpuBent { on_gpu: vec![false; self.meshes.len()], ..Default::default() };
        if self.pieces.is_empty() {
            return out;
        }
        let info = piece_mesh(&self.pieces, &mut out.pieces);
        let origin = DVec3::from(self.origin);
        let first_generated = self.models.len() as u32;
        // A recipe is drawn on the GPU when its numbers fit a copy-list entry.
        for (i, m) in self.meshes.iter().enumerate() {
            if let StoredMesh::Bent(b) = m {
                out.on_gpu[i] = b.params.len() <= MAX_CURVES && b.params.iter().all(|p| p.copies <= MAX_COPIES);
            }
        }
        // Package mesh -> number in `out.meshes`.
        let mut mesh_of = vec![u32::MAX; self.meshes.len()];
        let mut reach: Vec<Reach> = Vec::new();
        let mut reach_first: Vec<usize> = Vec::new();
        // Pieces of the group being walked: piece, copies, next list entry.
        let mut used: Vec<(u32, u32, u32)> = Vec::new();
        for (di, d) in self.draws.iter().enumerate() {
            let Some(mi) = d.mesh.checked_sub(first_generated).map(|m| m as usize) else { continue };
            let Some(StoredMesh::Bent(b)) = self.meshes.get(mi) else { continue };
            if !out.on_gpu[mi] {
                continue;
            }
            if mesh_of[mi] == u32::MAX {
                mesh_of[mi] = out.meshes.len() as u32;
                let center = grid(DVec3::from(b.anchor) - origin);
                let world = origin + center.as_dvec3();
                out.meshes.push(GpuBentMesh { center: center.to_array(), first_curve: out.curves.len() as u32, curve_count: b.params.len() as u32 });
                reach_first.push(reach.len());
                for p in &b.params {
                    let (c, r) = curve(p, world);
                    out.curves.push(c);
                    reach.push(r);
                }
                out.bent_vertices += b.vertex_count(&self.pieces) as u64;
            }
            let mesh = mesh_of[mi];
            let m = out.meshes[mesh as usize];
            let reach = &reach[reach_first[mesh as usize]..][..b.params.len()];
            let first: usize = b.submeshes[..d.submesh as usize].iter().map(|n| *n as usize).sum();
            let segs = &b.segments[first..first + b.submeshes[d.submesh as usize] as usize];
            if segs.is_empty() {
                continue;
            }
            // The group's box, then the sphere around its middle.
            let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            used.clear();
            for s in segs {
                let r = reach[s.params as usize];
                lo = lo.min(r.mid - r.reach);
                hi = hi.max(r.mid + r.reach);
                match used.iter_mut().find(|u| u.0 == s.piece) {
                    Some(u) => u.1 += 1,
                    None => used.push((s.piece, 1, 0)),
                }
            }
            let mid = grid(((lo + hi) * 0.5).as_dvec3());
            let radius = segs
                .iter()
                .map(|s| {
                    let r = reach[s.params as usize];
                    r.mid.distance(mid) + r.reach + cross(&b.params[s.params as usize], &info[s.piece as usize])
                })
                .fold(0.0f32, f32::max);
            // The sphere the CPU path measures from the bent vertices, when the package
            // carries it: the same LOD steps and size cut at the same distances. Without
            // it, the hull's sphere (larger: finer LODs further out than the CPU path).
            let (center, radius) = match b.bounds.get(d.submesh as usize) {
                Some(s) => ((DVec3::from(b.anchor) - origin).as_vec3() + Vec3::new(s[0], s[1], s[2]), s[3]),
                None => (Vec3::from(m.center) + mid, radius + 0.01),
            };
            let group = out.groups.len() as u32;
            out.groups.push(GpuBentGroup { mesh, material: d.material, center: center.to_array(), radius, draw: di as u32 });
            // LOD steps of the whole submesh, the rule of `BentMesh::expand`:
            // a LOD is kept while it is at least a fifth smaller than the one before.
            let size = |l: usize| -> u64 { used.iter().map(|u| (&info[u.0 as usize], u.1)).map(|(p, n)| u64::from(p.lods[l.min(p.lod_count as usize - 1)].index_count) * u64::from(n)).sum() };
            let mut lod_count = 1;
            while lod_count < MAX_LODS && used.iter().any(|u| info[u.0 as usize].lod_count as usize > lod_count) && size(lod_count) * 5 <= size(lod_count - 1) * 4 {
                lod_count += 1;
            }
            let mut errors = [0.0f32; MAX_LODS];
            for (l, e) in errors.iter_mut().enumerate().take(lod_count) {
                *e = used.iter().map(|u| &info[u.0 as usize]).map(|p| p.lods[l.min(p.lod_count as usize - 1)].error).fold(0.0, f32::max);
            }
            // One draw and one copy list per piece.
            let first_draw = out.draws.len();
            for u in used.iter_mut() {
                let p = &info[u.0 as usize];
                let mut lods = [Lod::default(); MAX_LODS];
                for (l, lod) in lods.iter_mut().enumerate().take(lod_count) {
                    *lod = Lod { error: errors[l], ..p.lods[l.min(p.lod_count as usize - 1)] };
                }
                u.2 = out.pieces.meshlet_vertices.len() as u32;
                out.draws.push(GpuBentDraw { group, piece: p.submesh, first_copy: u.2, copies: u.1, batch: p.batch, lod_count: lod_count as u32, lods });
                out.pieces.meshlet_vertices.resize(out.pieces.meshlet_vertices.len() + u.1 as usize, 0);
                out.copies += u64::from(u.1);
            }
            for s in segs {
                let u = used.iter_mut().find(|u| u.0 == s.piece).expect("counted above");
                out.pieces.meshlet_vertices[u.2 as usize] = s.k | s.params << 12;
                u.2 += 1;
            }
            debug_assert!(out.draws[first_draw..].iter().zip(used.iter()).all(|(d, u)| d.first_copy + d.copies == u.2));
            // Sorted (curve, then copy): the task stage bounds a run of entries by its first and last.
            for i in first_draw..out.draws.len() {
                let d = out.draws[i];
                out.pieces.meshlet_vertices[d.first_copy as usize..][..d.copies as usize].sort_unstable();
            }
        }
        out
    }
}

/// The farthest a vertex of the piece can sit from the curve.
fn cross(p: &BendParams, piece: &PieceInfo) -> f32 {
    if p.kind == KIND_CURVE {
        let x = piece.x[0].abs().max(piece.x[1].abs()) * p.scale.abs() + p.start_off[0].abs().max(p.end_off[0].abs());
        let y = piece.y_abs * p.scale.abs() + p.start_off[1].abs().max(p.end_off[1].abs());
        x.hypot(y)
    } else {
        let x = (piece.x[0] + p.offset).abs().max((piece.x[1] + p.offset).abs());
        x.hypot(piece.y_abs)
    }
}

fn curve(p: &BendParams, center: DVec3) -> (GpuCurve, Reach) {
    let c = &p.curve;
    let (p0, m0, p1, m1) = (DVec3::from(c.p0), DVec3::from(c.m0), DVec3::from(c.p1), DVec3::from(c.m1));
    // The curve as a cubic Bezier: it stays inside the hull of these four.
    let hull = [p0, p0 + m0 / 3.0, p1 - m1 / 3.0, p1];
    let mid = (hull[0] + hull[1] + hull[2] + hull[3]) * 0.25;
    let reach = hull.iter().map(|h| h.distance(mid)).fold(0.0, f64::max) as f32;
    let copies = p.copies.max(1);
    let curve = GpuCurve {
        q0: (p0 - center).as_vec3().to_array(),
        d: (p1 - p0).as_vec3().to_array(),
        m0: m0.as_vec3().to_array(),
        m1: m1.as_vec3().to_array(),
        kind: p.kind,
        copies,
        cover_copies: if p.kind == KIND_CURVE { (p.cover * f64::from(copies)) as f32 } else { 1.0 },
        z_hi: p.z_hi,
        div: p.div,
        scale: p.scale,
        offset: p.offset,
        start_off: p.start_off,
        end_off: p.end_off,
        roll: [c.r0 as f32, c.r1 as f32],
    };
    // The 32-bit curve differs from the 64-bit one by micrometres.
    (curve, Reach { mid: (mid - center).as_vec3(), reach: reach + 0.001 })
}

/// Lays every piece into `out`, one submesh each, and returns what the draws
/// need per piece. A piece with no triangle gets no submesh (no segment uses it).
fn piece_mesh(pieces: &[std::sync::Arc<SourcePiece>], out: &mut CookedMesh) -> Vec<PieceInfo> {
    let mut info = Vec::with_capacity(pieces.len());
    out.min = [f32::MAX; 3];
    out.max = [f32::MIN; 3];
    for piece in pieces {
        let piece: &SourcePiece = piece;
        if piece.lod_count == 0 || piece.pos.is_empty() {
            info.push(PieceInfo::default());
            continue;
        }
        let (vertex_base, index_base, meshlet_base) = (out.vertices.len() as u32, out.indices.len() as u32, out.meshlets.len() as u32);
        let (mv_base, mt_base) = (out.meshlet_vertices.len() as u32, out.meshlet_triangles.len() as u32);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for p in &piece.pos {
            lo = lo.min(Vec3::from(*p));
            hi = hi.max(Vec3::from(*p));
        }
        out.min = Vec3::from(out.min).min(lo).to_array();
        out.max = Vec3::from(out.max).max(hi).to_array();
        out.vertices.extend((0..piece.pos.len()).map(|i| Vertex { pos: piece.pos[i], normal: oct_encode(piece.nrm[i]), uv: piece.uv[i] }));
        out.indices.extend_from_slice(&piece.indices);
        out.meshlet_vertices.extend_from_slice(&piece.meshlet_vertices);
        out.meshlet_triangles.extend_from_slice(&piece.meshlet_triangles);
        let (mut most_v, mut most_t) = (1u32, 1u32);
        for m in &piece.meshlets {
            let (nv, nt) = (m[2] & 0xff, m[2] >> 8);
            most_v = most_v.max(nv);
            most_t = most_t.max(nt);
            // Bounds of the straight meshlet: the task shader takes its cross-section from them.
            let pos = |k: u32| Vec3::from(piece.pos[piece.meshlet_vertices[(m[0] + k) as usize] as usize]);
            let (mut mlo, mut mhi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for k in 0..nv {
                mlo = mlo.min(pos(k));
                mhi = mhi.max(pos(k));
            }
            let center = (mlo + mhi) * 0.5;
            let radius = (0..nv).map(|k| pos(k).distance_squared(center)).fold(0.0f32, f32::max).sqrt();
            out.meshlets.push(GpuMeshlet { vertex_offset: m[0] + mv_base, triangle_offset: m[1] + mt_base, counts: m[2], _pad: 0, center: center.to_array(), radius, cone_axis: [0.0; 3], cone_cutoff: 1.0 });
        }
        let center = (lo + hi) * 0.5;
        let radius = piece.pos.iter().map(|p| Vec3::from(*p).distance_squared(center)).fold(0.0f32, f32::max).sqrt();
        let mut sub = Submesh { material: 0, part: 0, vertex_base, vertex_count: piece.pos.len() as u32, center: center.to_array(), radius, lod_count: piece.lod_count, ..Default::default() };
        for l in 0..piece.lod_count as usize {
            let lod = piece.lods[l];
            sub.lods[l] = Lod { first_index: index_base + lod.first_index, index_count: lod.index_count, first_meshlet: meshlet_base + lod.first_meshlet, meshlet_count: lod.meshlet_count, error: lod.error, _pad: [0; 3] };
        }
        let batch = (MESHLET_VERTICES as u32 / most_v).min(MESHLET_TRIANGLES as u32 / most_t).clamp(1, 31);
        info.push(PieceInfo { submesh: out.submeshes.len() as u32, x: [lo.x, hi.x], y_abs: lo.y.abs().max(hi.y.abs()), batch, lod_count: sub.lod_count, lods: sub.lods });
        out.submeshes.push(sub);
    }
    info
}

/// The vertex stage's math in 32-bit, for tests and tools: position relative
/// to the center of the curve's mesh, and the normal. Keep in step with `bend_vertex` in
/// `wts-render/shaders/common.glsl`.
pub fn bend_f32(c: &GpuCurve, k: u32, v: [f32; 3], n: [f32; 3]) -> (Vec3, Vec3) {
    let (q0, d, m0, m1) = (Vec3::from(c.q0), Vec3::from(c.d), Vec3::from(c.m0), Vec3::from(c.m1));
    let copies = c.copies as f32;
    let mut along = ((c.z_hi - v[2]) / c.div).clamp(0.0, 1.0);
    if along > 0.999999 {
        along = 1.0;
    }
    let (t, x, y, nx, nz);
    if c.kind == KIND_CURVE {
        t = ((k as f32 + along * c.cover_copies) / copies).min(1.0);
        x = v[0] * c.scale + c.start_off[0] * (1.0 - t) + c.end_off[0] * t;
        y = v[1] * c.scale + c.start_off[1] * (1.0 - t) + c.end_off[1] * t;
        (nx, nz) = (n[0], n[2]);
    } else {
        if c.kind == crate::bent::KIND_TEMPLATE_LEFT {
            along = 1.0 - along;
            x = -(v[0] + c.offset);
            (nx, nz) = (-n[0], -n[2]);
        } else {
            x = v[0] + c.offset;
            (nx, nz) = (n[0], n[2]);
        }
        t = (k as f32 + along) / copies;
        y = v[1];
    }
    let (t2, t3) = (t * t, t * t * t);
    let p = q0 + (3.0 * t2 - 2.0 * t3) * d + (t3 - 2.0 * t2 + t) * m0 + (t3 - t2) * m1;
    let dv = (6.0 * t - 6.0 * t2) * d + (3.0 * t2 - 4.0 * t + 1.0) * m0 + (3.0 * t2 - 2.0 * t) * m1;
    let flat = Vec3::new(dv.x, 0.0, dv.z).try_normalize().unwrap_or(Vec3::NEG_Z);
    let right = Vec3::new(-flat.z, 0.0, flat.x);
    let fwd = dv.try_normalize().unwrap_or(Vec3::NEG_Z);
    let mut up = right.cross(fwd).try_normalize().unwrap_or(Vec3::Y);
    let mut right = right;
    // Roads and templates keep their heights on the unrolled up (spec road-node-roll 3.3); curve items use the rolled one.
    let up0 = up;
    if c.roll != [0.0; 2] {
        let (s, co) = (c.roll[0] + (c.roll[1] - c.roll[0]) * (t * t * (3.0 - 2.0 * t))).sin_cos();
        (right, up) = (right * co + up * s, up * co - right * s);
    }
    if c.kind != KIND_CURVE {
        up = up0;
    }
    (p + right * x + up * y, right * nx + up * n[1] - fwd * nz)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bent::{BentMesh, CurveRec, KIND_TEMPLATE_LEFT, KIND_TEMPLATE_RIGHT, Segment};
    use crate::sector::{SectorDraw, SectorInstance};
    use std::sync::Arc;

    /// A fence post strip: 3 m long, 0.4 m wide, 1.5 m high, four cross-sections.
    fn piece() -> SourcePiece {
        let mut pos = Vec::new();
        let mut nrm = Vec::new();
        let mut uv = Vec::new();
        for i in 0..4 {
            let z = -(i as f32);
            pos.extend([[-0.2, 0.0, z], [0.2, 0.0, z], [0.0, 1.5, z]]);
            nrm.extend([[-0.8, 0.6, 0.0], [0.8, 0.6, 0.0], [0.0, 0.6, 0.8]]);
            uv.extend([[0.0, z], [1.0, z], [0.5, z]]);
        }
        let mut idx = Vec::new();
        for i in 0..3u32 {
            let (a, b) = (i * 3, i * 3 + 3);
            idx.extend([a, a + 1, b, a + 1, b + 1, b, a + 1, a + 2, b + 1, a + 2, b + 2, b + 1]);
        }
        SourcePiece::cook(&pos, &nrm, &uv, &idx)
    }

    fn package(params: Vec<BendParams>, segments: Vec<Segment>) -> SectorPackage {
        let origin = [-104_000.0, 0.0, 12_000.0];
        let anchor = [-102_000.0, 0.0, 14_000.0];
        let n = segments.len() as u32;
        let mut pkg = SectorPackage::default();
        pkg.origin = origin;
        pkg.pieces = vec![Arc::new(piece())];
        let mesh = BentMesh { anchor, params, segments, submeshes: vec![n], bounds: Vec::new() };
        pkg.meshes = vec![StoredMesh::Bent(BentMesh { bounds: mesh.measure(&pkg.pieces), ..mesh })];
        pkg.materials = vec!["/m.mat".into()];
        pkg.instances = vec![SectorInstance { local: [2000.0, 0.0, 2000.0], basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] }];
        pkg.draws = vec![SectorDraw { mesh: 0, submesh: 0, instance: 0, material: 0 }];
        pkg
    }

    /// An S-bend that also climbs, far from the sector origin.
    fn bend() -> CurveRec {
        CurveRec { p0: [-100_310.0, 12.0, 15_650.0], m0: [90.0, 6.0, -40.0], p1: [-100_230.0, 19.0, 15_600.0], m1: [40.0, -3.0, -90.0], r0: 0.0, r1: 0.0, f0: [0.0; 3], f1: [0.0; 3] }
    }

    #[test]
    fn the_vertex_stage_matches_the_cpu_bend() {
        let kinds = [
            BendParams { kind: KIND_CURVE, copies: 31, z_hi: 0.0, div: 3.0, scale: 1.3, start_off: [0.5, 0.1], end_off: [-0.7, 0.4], cover: 1.0 / 31.0, curve: bend(), ..Default::default() },
            BendParams { kind: KIND_CURVE, copies: 12, z_hi: 0.0, div: 3.0, scale: 1.0, cover: 3.0 / 96.0, curve: bend(), ..Default::default() },
            BendParams { kind: KIND_TEMPLATE_RIGHT, copies: 31, z_hi: 0.0, div: 3.0, offset: 7.5, curve: bend(), ..Default::default() },
            BendParams { kind: KIND_TEMPLATE_LEFT, copies: 31, z_hi: 0.0, div: 3.0, offset: 7.5, curve: bend(), ..Default::default() },
        ];
        for p in kinds {
            let segments = (0..p.copies).map(|k| Segment { params: 0, piece: 0, k }).collect();
            let pkg = package(vec![p], segments);
            let g = pkg.gpu_bent();
            assert_eq!((g.meshes.len(), g.curves.len(), g.groups.len(), g.draws.len(), g.on_gpu[0]), (1, 1, 1, 1, true));
            let (c, draw, group) = (&g.curves[0], &g.draws[0], &g.groups[0]);
            assert_eq!((draw.copies, g.copies), (p.copies, u64::from(p.copies)));
            let center = Vec3::from(g.meshes[0].center);
            let world = DVec3::from(pkg.origin) + center.as_dvec3();
            let src = &pkg.pieces[0];
            let (mut worst, mut worst_n, mut far) = (0.0f64, 0.0f64, 0.0f64);
            for k in 0..p.copies {
                for i in 0..src.pos.len() {
                    let (want, want_n) = p.bend(k, src.pos[i], src.nrm[i]);
                    let (got, got_n) = bend_f32(c, k, src.pos[i], src.nrm[i]);
                    worst = worst.max((world + got.as_dvec3()).distance(want));
                    worst_n = worst_n.max(got_n.as_dvec3().distance(want_n));
                    far = far.max(f64::from((center + got).distance(Vec3::from(group.center))));
                }
            }
            // 32-bit against 64-bit, 2.3 km from the mesh center: a fifth of a millimetre at most.
            assert!(worst < 3e-4, "position off by {worst} m (kind {})", p.kind);
            assert!(worst_n < 1e-4, "normal off by {worst_n}");
            // The group's sphere is the one `expand` measures (the CPU path's draw sphere:
            // instance at the anchor plus the submesh's middle), so it holds every vertex
            // of the 32-bit bend to within the difference of the two bends.
            let mut cpu = CookedMesh::default();
            pkg.decode_mesh(0, &mut cpu);
            let s = cpu.submeshes[0];
            let at = (DVec3::new(-102_000.0, 0.0, 14_000.0) - DVec3::from(pkg.origin)).as_vec3() + Vec3::from(s.center);
            assert_eq!((group.center, group.radius), (at.to_array(), s.radius));
            assert!(far <= f64::from(group.radius) + 3e-4, "{far} > {}", group.radius);
        }
    }

    #[test]
    fn copies_meet_without_a_gap() {
        // Where one copy ends and the next starts the two vertices are the same bits.
        for kind in [KIND_CURVE, KIND_TEMPLATE_RIGHT, KIND_TEMPLATE_LEFT] {
            let p = BendParams { kind, copies: 37, z_hi: 0.0, div: 3.0, scale: 1.0, offset: 2.0, cover: 1.0 / 37.0, curve: bend(), ..Default::default() };
            let pkg = package(vec![p], vec![Segment { params: 0, piece: 0, k: 0 }]);
            let c = pkg.gpu_bent().curves[0];
            for k in 0..36 {
                let (end, start) = if kind == KIND_TEMPLATE_LEFT { ([0.2, 0.0, 0.0], [0.2, 0.0, -3.0]) } else { ([0.2, 0.0, -3.0], [0.2, 0.0, 0.0]) };
                let a = bend_f32(&c, k, end, [0.0, 1.0, 0.0]).0;
                let b = bend_f32(&c, k + 1, start, [0.0, 1.0, 0.0]).0;
                assert_eq!(a.to_array().map(f32::to_bits), b.to_array().map(f32::to_bits), "kind {kind} copy {k}");
            }
        }
    }

    #[test]
    fn a_piece_gets_one_draw_and_a_list_of_its_copies() {
        // Copies 0, 1, 2 and 5, 6 of one piece on the second of two curves.
        let p = BendParams { kind: KIND_CURVE, copies: 8, z_hi: 0.0, div: 3.0, scale: 1.0, cover: 0.125, curve: bend(), ..Default::default() };
        let pkg = package(vec![p, p], [0, 1, 2, 5, 6].iter().map(|k| Segment { params: 1, piece: 0, k: *k }).collect());
        let g = pkg.gpu_bent();
        assert_eq!((g.curves.len(), g.draws.len(), g.copies, g.bent_vertices), (2, 1, 5, 60));
        let d = &g.draws[0];
        let list = &g.pieces.meshlet_vertices[d.first_copy as usize..][..d.copies as usize];
        assert_eq!(list, [1 << 12, 1 | 1 << 12, 2 | 1 << 12, 5 | 1 << 12, 6 | 1 << 12]);
        // The piece mesh: 12 vertices, one submesh; the draw's LODs are the piece's.
        let s = g.pieces.submeshes[0];
        assert_eq!((g.pieces.vertices.len(), g.pieces.submeshes.len(), s.vertex_count), (12, 1, 12));
        assert_eq!((d.lods[0].first_index, d.lods[0].index_count, d.lods[0].meshlet_count), (s.lods[0].first_index, s.lods[0].index_count, s.lods[0].meshlet_count));
        assert!(d.batch >= 1 && d.batch * 12 <= 64);
        // Too many copies for a list entry: left to the CPU path.
        let long = BendParams { copies: MAX_COPIES + 1, ..p };
        let g = package(vec![long], vec![Segment { params: 0, piece: 0, k: 0 }]).gpu_bent();
        assert!(!g.on_gpu[0] && g.draws.is_empty());
    }
}
