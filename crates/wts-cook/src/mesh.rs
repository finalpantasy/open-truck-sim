//! Meshes: submeshes with automatic LODs and meshlets.

use bytemuck::{Pod, Zeroable};
use meshopt::{SimplifyOptions, VertexDataAdapter};

pub const MAX_LODS: usize = 4;
pub const MESHLET_VERTICES: usize = 64;
pub const MESHLET_TRIANGLES: usize = 124;

/// 24 bytes: position, octahedral normal (two snorm16), uv.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: u32,
    pub uv: [f32; 2],
}

/// 24 bytes beside a [`Vertex`], for materials that need more than one UV set
/// or the vertex colour: colour as stored (RGBA bytes, shaders use it times 2),
/// the second and third UV set, one spare word. Kept out of [`Vertex`] so the
/// depth and shadow passes read the same 24 bytes as before.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct VertexExtra {
    pub color: [u8; 4],
    pub uv1: [f32; 2],
    pub uv2: [f32; 2],
    pub spare: u32,
}

/// The optional streams of one [`MeshInput`]; an empty slice means "not in the model".
#[derive(Debug, Clone, Copy, Default)]
pub struct PieceExtra<'a> {
    pub colors: &'a [[u8; 4]],
    pub uv1: &'a [[f32; 2]],
    pub uv2: &'a [[f32; 2]],
}

/// Octahedral encoding of a unit normal into two snorm16 values.
pub fn oct_encode(n: [f32; 3]) -> u32 {
    let l = n[0].abs() + n[1].abs() + n[2].abs();
    let (mut x, mut y) = if l > 0.0 { (n[0] / l, n[1] / l) } else { (0.0, 1.0) };
    if n[2] < 0.0 {
        let (ox, oy) = (x, y);
        x = (1.0 - oy.abs()) * ox.signum();
        y = (1.0 - ox.abs()) * oy.signum();
    }
    let q = |v: f32| ((v.clamp(-1.0, 1.0) * 32767.0).round() as i16) as u16 as u32;
    q(x) | (q(y) << 16)
}

/// One meshlet as the GPU reads it (48 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct GpuMeshlet {
    /// Into the mesh's meshlet vertex list (indices relative to the submesh).
    pub vertex_offset: u32,
    /// Into the mesh's meshlet triangle list (one u32 per triangle, 3x u8).
    pub triangle_offset: u32,
    /// vertex count | triangle count << 8
    pub counts: u32,
    pub _pad: u32,
    pub center: [f32; 3],
    pub radius: f32,
    pub cone_axis: [f32; 3],
    pub cone_cutoff: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct Lod {
    /// Into the mesh's index list (indices relative to the submesh).
    pub first_index: u32,
    pub index_count: u32,
    pub first_meshlet: u32,
    pub meshlet_count: u32,
    /// World-space error of this LOD against LOD 0, in model units.
    pub error: f32,
    pub _pad: [u32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct Submesh {
    /// Material slot of the model (`pmd` material index), or a material id
    /// for meshes the world builds.
    pub material: u32,
    pub part: u32,
    pub vertex_base: u32,
    pub vertex_count: u32,
    pub center: [f32; 3],
    pub radius: f32,
    pub lod_count: u32,
    pub _pad: [u32; 3],
    pub lods: [Lod; MAX_LODS],
}

#[derive(Debug, Clone, Default)]
pub struct CookedMesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub meshlet_vertices: Vec<u32>,
    pub meshlet_triangles: Vec<u32>,
    pub meshlets: Vec<GpuMeshlet>,
    pub submeshes: Vec<Submesh>,
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// One per vertex, or empty when no piece had a colour or a second UV set
    /// (generated roads and terrain): the renderer then uses colour 0.5 and UV set 0.
    pub extras: Vec<VertexExtra>,
    /// How `extras` is laid out. Empty: one [`VertexExtra`] per vertex. Else `extras` is
    /// packed words in 24-byte rows and this holds, per submesh, its form and the row where
    /// its extras start. Form 1 keeps the colour only (UV sets 1 and 2 equal set 0), 2 the
    /// colour and UV set 1 (set 2 equals set 1), 3 everything; [`extras_words`] words each,
    /// vertex after vertex. With [`EXTRAS_INDEXED`] added the rows start with one word per
    /// vertex instead: how many words after the submesh's start that vertex's extra sits,
    /// so vertices that repeat a piece share one copy.
    pub extras_subs: Vec<[u32; 2]>,
}

/// Added to a submesh's extras form: one index word per vertex, extras stored once.
pub const EXTRAS_INDEXED: u32 = 4;

/// Words per vertex of a packed extras form (1: colour, 2: colour and UV set 1, 3: all six).
pub fn extras_words(form: u32) -> u32 {
    match form & 3 {
        1 => 1,
        2 => 3,
        _ => 6,
    }
}


/// One piece to cook.
pub struct MeshInput<'a> {
    pub material: u32,
    pub part: u32,
    pub positions: &'a [[f32; 3]],
    pub normals: &'a [[f32; 3]],
    pub uvs: &'a [[f32; 2]],
    pub indices: &'a [u32],
}

fn sphere(points: impl Iterator<Item = [f32; 3]> + Clone) -> ([f32; 3], f32) {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for p in points.clone() {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    let c = [0, 1, 2].map(|i| (lo[i] + hi[i]) * 0.5);
    let r = points.map(|p| (0..3).map(|i| (p[i] - c[i]).powi(2)).sum::<f32>()).fold(0.0f32, f32::max).sqrt();
    (c, r)
}

/// Cooks pieces into one mesh: LODs and meshlets per piece.
pub fn cook_mesh(pieces: &[MeshInput<'_>]) -> CookedMesh {
    cook_mesh_ex(pieces, &[])
}

/// [`cook_mesh`] with the optional vertex streams: `extras[i]` belongs to
/// `pieces[i]` (missing entries count as empty). The vertex order of a piece
/// is kept, so an extra sits at its vertex's index.
pub fn cook_mesh_ex(pieces: &[MeshInput<'_>], extras: &[PieceExtra<'_>]) -> CookedMesh {
    wts_trace::span!("cook_mesh");
    let mut out = CookedMesh { min: [f32::MAX; 3], max: [f32::MIN; 3], ..Default::default() };
    let any_extra = extras.iter().any(|e| !e.colors.is_empty() || !e.uv1.is_empty() || !e.uv2.is_empty());
    for (pi, piece) in pieces.iter().enumerate() {
        if any_extra && !piece.positions.is_empty() && piece.indices.len() >= 3 {
            let e = extras.get(pi).copied().unwrap_or_default();
            out.extras.extend((0..piece.positions.len()).map(|i| {
                let uv0 = piece.uvs.get(i).copied().unwrap_or([0.0; 2]);
                let uv1 = e.uv1.get(i).copied().unwrap_or(uv0);
                VertexExtra { color: e.colors.get(i).copied().unwrap_or([128; 4]), uv1, uv2: e.uv2.get(i).copied().unwrap_or(uv1), spare: 0 }
            }));
        }
        let n = piece.positions.len();
        if n == 0 || piece.indices.len() < 3 {
            continue;
        }
        let vertex_base = out.vertices.len() as u32;
        let verts: Vec<Vertex> = (0..n)
            .map(|i| Vertex {
                pos: piece.positions[i],
                normal: oct_encode(piece.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0])),
                uv: piece.uvs.get(i).copied().unwrap_or([0.0; 2]),
            })
            .collect();
        for p in piece.positions {
            for k in 0..3 {
                out.min[k] = out.min[k].min(p[k]);
                out.max[k] = out.max[k].max(p[k]);
            }
        }
        let (center, radius) = sphere(piece.positions.iter().copied());
        let bytes: &[u8] = bytemuck::cast_slice(&verts);
        let adapter = VertexDataAdapter::new(bytes, std::mem::size_of::<Vertex>(), 0).expect("vertex adapter");
        let scale = meshopt::simplify_scale(&adapter);
        let mut sub = Submesh {
            material: piece.material,
            part: piece.part,
            vertex_base,
            vertex_count: n as u32,
            center,
            radius,
            ..Default::default()
        };
        let mut current = meshopt::optimize_vertex_cache(piece.indices, n);
        let mut error = 0.0f32;
        for lod in 0..MAX_LODS {
            let first_meshlet = out.meshlets.len() as u32;
            let ml = meshopt::build_meshlets(&current, &adapter, MESHLET_VERTICES, MESHLET_TRIANGLES, 0.25);
            for m in ml.iter() {
                let b = meshopt::compute_meshlet_bounds(m, &adapter);
                let vertex_offset = out.meshlet_vertices.len() as u32;
                let triangle_offset = out.meshlet_triangles.len() as u32;
                out.meshlet_vertices.extend_from_slice(m.vertices);
                out.meshlet_triangles.extend(
                    m.triangles.chunks_exact(3).map(|t| u32::from(t[0]) | u32::from(t[1]) << 8 | u32::from(t[2]) << 16),
                );
                out.meshlets.push(GpuMeshlet {
                    vertex_offset,
                    triangle_offset,
                    counts: m.vertices.len() as u32 | ((m.triangles.len() / 3) as u32) << 8,
                    _pad: 0,
                    center: b.center,
                    radius: b.radius,
                    cone_axis: b.cone_axis,
                    cone_cutoff: b.cone_cutoff,
                });
            }
            sub.lods[lod] = Lod {
                first_index: out.indices.len() as u32,
                index_count: current.len() as u32,
                first_meshlet,
                meshlet_count: out.meshlets.len() as u32 - first_meshlet,
                error,
                _pad: [0; 3],
            };
            out.indices.extend_from_slice(&current);
            sub.lod_count = lod as u32 + 1;
            // Next LOD: half the triangles, keeping the open borders so
            // pieces that meet (road copies, terrain) do not crack apart.
            if lod + 1 == MAX_LODS || current.len() < 3 * 64 {
                break;
            }
            let target = (current.len() / 2) / 3 * 3;
            let mut e = 0.0f32;
            let next = meshopt::simplify(&current, &adapter, target, 0.02, SimplifyOptions::LockBorder, Some(&mut e));
            if next.len() < 3 || next.len() as f32 > current.len() as f32 * 0.8 {
                break;
            }
            error = error.max(e * scale);
            current = meshopt::optimize_vertex_cache(&next, n);
        }
        out.vertices.extend(verts);
        out.submeshes.push(sub);
    }
    out
}

impl CookedMesh {
    pub fn triangle_count(&self) -> usize {
        self.submeshes.iter().map(|s| s.lods[0].index_count as usize / 3).sum()
    }

    /// Our cache file layout: magic, version, stamp hash, then six counted
    /// arrays of plain values.
    pub fn to_bytes(&self, stamp: u64) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"WTSM");
        b.extend_from_slice(&crate::COOK_VERSION.to_le_bytes());
        b.extend_from_slice(&stamp.to_le_bytes());
        b.extend_from_slice(bytemuck::cast_slice(&self.min));
        b.extend_from_slice(bytemuck::cast_slice(&self.max));
        fn arr<T: Pod>(b: &mut Vec<u8>, v: &[T]) {
            b.extend_from_slice(&(v.len() as u32).to_le_bytes());
            b.extend_from_slice(bytemuck::cast_slice(v));
        }
        arr(&mut b, &self.vertices);
        arr(&mut b, &self.indices);
        arr(&mut b, &self.meshlet_vertices);
        arr(&mut b, &self.meshlet_triangles);
        arr(&mut b, &self.meshlets);
        arr(&mut b, &self.submeshes);
        arr(&mut b, &self.extras);
        b
    }

    /// Reads a cache file; None when it is damaged, from another cooker
    /// version, or cooked from a different source (`stamp`).
    pub fn from_bytes(b: &[u8], stamp: u64) -> Option<Self> {
        if b.len() < 40 || &b[0..4] != b"WTSM" {
            return None;
        }
        if u32::from_le_bytes(b[4..8].try_into().ok()?) != crate::COOK_VERSION || u64::from_le_bytes(b[8..16].try_into().ok()?) != stamp {
            return None;
        }
        let mut at = 16;
        let mut f3 = || -> Option<[f32; 3]> {
            let v = bytemuck::pod_read_unaligned::<[f32; 3]>(b.get(at..at + 12)?);
            at += 12;
            Some(v)
        };
        let min = f3()?;
        let max = f3()?;
        fn arr<T: Pod>(b: &[u8], at: &mut usize) -> Option<Vec<T>> {
            let n = u32::from_le_bytes(b.get(*at..*at + 4)?.try_into().ok()?) as usize;
            *at += 4;
            let len = n * std::mem::size_of::<T>();
            let s = b.get(*at..*at + len)?;
            *at += len;
            Some(bytemuck::pod_collect_to_vec(s))
        }
        Some(CookedMesh {
            extras_subs: Vec::new(),
            vertices: arr(b, &mut at)?,
            indices: arr(b, &mut at)?,
            meshlet_vertices: arr(b, &mut at)?,
            meshlet_triangles: arr(b, &mut at)?,
            meshlets: arr(b, &mut at)?,
            submeshes: arr(b, &mut at)?,
            min,
            max,
            // A file from before the extras were written ends here: cook it again.
            extras: arr(b, &mut at)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(n: usize) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>) {
        let mut p = Vec::new();
        for z in 0..=n {
            for x in 0..=n {
                let h = ((x as f32) * 0.3).sin() * 0.01;
                p.push([x as f32, h, z as f32]);
            }
        }
        let mut idx = Vec::new();
        for z in 0..n {
            for x in 0..n {
                let i = (z * (n + 1) + x) as u32;
                let w = (n + 1) as u32;
                idx.extend_from_slice(&[i, i + w, i + 1, i + 1, i + w, i + w + 1]);
            }
        }
        let nrm = vec![[0.0, 1.0, 0.0]; p.len()];
        let uv = vec![[0.0; 2]; p.len()];
        (p, nrm, uv, idx)
    }

    #[test]
    fn lods_and_meshlets_round_trip() {
        let (p, n, uv, idx) = grid(40);
        let m = cook_mesh(&[MeshInput { material: 3, part: 0, positions: &p, normals: &n, uvs: &uv, indices: &idx }]);
        let s = m.submeshes[0];
        assert!(s.lod_count >= 2, "a flat grid simplifies");
        assert!(s.lods[1].index_count < s.lods[0].index_count);
        // Every LOD 0 triangle is in exactly one meshlet.
        let tris: u32 = m.meshlets[s.lods[0].first_meshlet as usize..][..s.lods[0].meshlet_count as usize].iter().map(|m| m.counts >> 8).sum();
        assert_eq!(tris * 3, s.lods[0].index_count);
        let back = CookedMesh::from_bytes(&m.to_bytes(7), 7).unwrap();
        assert_eq!(back.indices, m.indices);
        assert!(CookedMesh::from_bytes(&m.to_bytes(7), 8).is_none(), "changed source re-cooks");
    }

    #[test]
    fn oct_normal() {
        let up = oct_encode([0.0, 0.0, 1.0]);
        assert_eq!(up & 0xffff, 0);
        let down = oct_encode([0.0, 0.0, -1.0]);
        assert_ne!(down, up);
    }
}
