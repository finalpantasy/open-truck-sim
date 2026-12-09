//! Models: `.pmd` descriptor (looks, variants, per-part attributes, material
//! paths) and `.pmg` geometry (version 0x15: parts, pieces, interleaved vertex
//! streams, 16-bit indices).
//!
//! Sources (public): mwl4's ConverterPIX (open source, `prefab/model.cpp`,
//! `structs/pmg_0x15.h`, `structs/pmd_0x04.h`) and sk-zk's TruckLib model
//! reader (MIT). Written from Roadwright's `rw-prefab` reader, which follows
//! the same sources.

use anyhow::{Context, Result, anyhow, ensure};

use crate::vfs::Vfs;

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(b.get(at..at + 4).ok_or_else(|| anyhow!("cut short at {at:#x}"))?.try_into()?))
}
fn i32_at(b: &[u8], at: usize) -> Result<i32> {
    Ok(u32_at(b, at)? as i32)
}
fn u64_at(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(b.get(at..at + 8).ok_or_else(|| anyhow!("cut short at {at:#x}"))?.try_into()?))
}
fn f32_at(b: &[u8], at: usize) -> Result<f32> {
    Ok(f32::from_bits(u32_at(b, at)?))
}
fn f32x3(b: &[u8], at: usize) -> Result<[f32; 3]> {
    Ok([f32_at(b, at)?, f32_at(b, at + 4)?, f32_at(b, at + 8)?])
}

/// `.pmd` version 4.
#[derive(Debug, Clone, Default)]
pub struct Descriptor {
    pub looks: Vec<u64>,
    pub variants: Vec<u64>,
    /// `visible[variant][part]` from the `visible` part attribute.
    pub visible: Vec<Vec<bool>>,
    /// `materials[look][material]`: `.mat` path.
    pub materials: Vec<Vec<String>>,
}

impl Descriptor {
    pub fn parse(data: &[u8]) -> Result<Self> {
        ensure!(u32_at(data, 0)? == 4, "pmd version {}", u32_at(data, 0)?);
        let h: Vec<usize> = (0..15).map(|i| u32_at(data, 4 + 4 * i).map(|v| v as usize)).collect::<Result<_>>()?;
        let (material_count, look_count, variant_count, part_count, attrib_count, value_size) = (h[0], h[1], h[3], h[4], h[5], h[6]);
        let (looks_at, variants_at, ranges_at, values_at, attribs_at, table_at) = (h[8], h[9], h[10], h[11], h[12], h[13]);
        let mut d = Descriptor::default();
        for i in 0..look_count {
            d.looks.push(u64_at(data, looks_at + 8 * i)?);
        }
        for i in 0..variant_count {
            d.variants.push(u64_at(data, variants_at + 8 * i)?);
        }
        let visible_token = crate::token("visible");
        let mut attribs = Vec::new();
        for i in 0..attrib_count {
            let p = attribs_at + 16 * i;
            attribs.push((u64_at(data, p)?, u32_at(data, p + 12)? as usize));
        }
        let mut ranges = Vec::new();
        for i in 0..part_count {
            ranges.push((u32_at(data, ranges_at + 8 * i)? as usize, u32_at(data, ranges_at + 8 * i + 4)? as usize));
        }
        for v in 0..variant_count {
            let row = ranges
                .iter()
                .map(|&(a, b)| {
                    (a..b).filter_map(|k| attribs.get(k)).find(|at| at.0 == visible_token).is_none_or(|at| {
                        let o = values_at + v * value_size + at.1;
                        data.get(o..o + 4).is_none_or(|b| b != [0, 0, 0, 0])
                    })
                })
                .collect();
            d.visible.push(row);
        }
        for look in 0..look_count {
            let mut row = Vec::new();
            for mat in 0..material_count {
                let at = u32_at(data, table_at + 4 * (look * material_count + mat))? as usize;
                let end = data.get(at..).and_then(|s| s.iter().position(|&b| b == 0)).ok_or_else(|| anyhow!("material path not terminated"))?;
                row.push(String::from_utf8_lossy(&data[at..at + end]).into_owned());
            }
            d.materials.push(row);
        }
        Ok(d)
    }
}

/// One drawable piece of a model.
#[derive(Debug, Clone, Default)]
pub struct Piece {
    pub part: usize,
    pub material: usize,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Vertex colour as stored (RGBA bytes; shaders use it times 2). Empty when
    /// the piece has no colour stream.
    pub colors: Vec<[u8; 4]>,
    /// Second and third UV sets; empty when the piece has fewer sets.
    pub uv1: Vec<[f32; 2]>,
    pub uv2: Vec<[f32; 2]>,
    /// The set vertex slot 6 (the `tsnmapuv` normal map) names in `uv_mask`, when it is set 2 or later; else empty
    /// (set 1 is `uv1`).
    pub uv_nmap: Vec<[f32; 2]>,
    /// Which UV set each texture of the material reads: four bits per texture, texture 0
    /// lowest (ConverterPIX `pmg_0x15.h`, `m_texcoord_mask`). Not applied by the cooker yet
    /// (docs/parity-defects.md, rows 12 and 15).
    pub uv_mask: u32,
    /// Skinned pieces: up to four skeleton bones per vertex and their weights (0 to 255,
    /// summing to 255). Empty when the piece has no skin streams.
    pub bone_index: Vec<[u8; 4]>,
    pub bone_weight: Vec<[u8; 4]>,
    pub indices: Vec<u32>,
}

/// One bone of a skinned model's skeleton (ConverterPIX `pmg_0x15.h`, `pmg_bone_data_t`,
/// 200 bytes: name, bind matrix and its inverse, then the bind pose relative to the parent
/// as stretch, rotation, translation, scale and the sign of the determinant, parent index).
#[derive(Debug, Clone, PartialEq)]
pub struct Bone {
    pub name: String,
    /// As stored, sixteen floats (see `skin` tests for the convention found in the files).
    pub matrix: [f32; 16],
    pub matrix_inverse: [f32; 16],
    /// Bind pose relative to the parent: rotation (x, y, z, w), translation, scale.
    pub rotation: [f32; 4],
    pub translation: [f32; 3],
    pub scale: [f32; 3],
    pub sign: f32,
    /// `None` for a root (stored as 255 or as the bone's own index).
    pub parent: Option<usize>,
}

/// A model ready to cook: pieces of every part, with per-variant visibility.
#[derive(Debug, Clone, Default)]
pub struct Model {
    pub path: String,
    pub pieces: Vec<Piece>,
    pub part_names: Vec<u64>,
    pub desc: Descriptor,
    /// The skeleton; empty for a rigid model.
    pub bones: Vec<Bone>,
    pub min: [f32; 3],
    pub max: [f32; 3],
}

/// A part the game collides with and never draws: its name starts `coll` or `_col` (prefab-vegetation.md 2.5).
fn is_collision_part(name: u64) -> bool {
    let n = crate::token_text(name);
    n.starts_with("coll") || n.starts_with("_col")
}

/// The game's collision mesh of a `.pmg`: every piece of every part whose name begins `coll`
/// (`coll`, `coll_*`, `collpart1`, `collp*`), positions and triangles as authored, in the
/// model's frame (`A:/dev/wts-re/specs/item-collision-and-curves.md` section 9). Empty when the
/// model has no such part. Pieces are joined; triangles index the joined positions. `keep` picks
/// parts by index: a model with variants can carry one `coll` part per variant (a gate shut and
/// swung either way, `tx_gate_metal_05`), and only the drawn variant's parts stand.
pub fn collision_mesh(pmg: &[u8], keep: &dyn Fn(usize) -> bool) -> Result<(Vec<[f32; 3]>, Vec<[u32; 3]>)> {
    collision_mesh_materials(pmg, keep).map(|(p, t, _)| (p, t))
}

/// [`collision_mesh`] with each triangle's material: its piece's index into the `.pmd` material list, which
/// gives the piece's substance (spec item-collision-and-curves section 10).
#[allow(clippy::type_complexity)]
pub fn collision_mesh_materials(pmg: &[u8], keep: &dyn Fn(usize) -> bool) -> Result<(Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<u32>)> {
    ensure!(u32_at(pmg, 0)? == PMG_MAGIC, "not a 0x15 pmg");
    let (piece_count, part_count) = (u32_at(pmg, 4)? as usize, u32_at(pmg, 8)? as usize);
    let (part_off, piece_off) = (u32_at(pmg, 0x4c)? as usize, u32_at(pmg, 0x54)? as usize);
    let (mut points, mut tris, mut mats) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..part_count {
        let p = part_off + i * PMG_PART;
        if !keep(i) || !crate::token_text(u64_at(pmg, p)?).starts_with("coll") && !crate::token_text(u64_at(pmg, p)?).starts_with("_col") {
            continue;
        }
        let (n, first) = (u32_at(pmg, p + 8)? as usize, u32_at(pmg, p + 12)? as usize);
        for k in first..(first + n).min(piece_count) {
            let q = piece_off + k * PMG_PIECE;
            let (index_count, vertex_count) = (u32_at(pmg, q)? as usize, u32_at(pmg, q + 4)? as usize);
            let (stride, sp, index_at) = (u32_at(pmg, q + 0x3c)? as usize, i32_at(pmg, q + 0x40)?, u32_at(pmg, q + 0x60)? as usize);
            if sp < 0 || vertex_count == 0 {
                continue;
            }
            ensure!(stride > 0 || vertex_count == 1, "piece {k} has {vertex_count} vertices and stride 0");
            let base = points.len() as u32;
            for v in 0..vertex_count {
                points.push(f32x3(pmg, sp as usize + v * stride)?);
            }
            ensure!(index_at + 2 * index_count <= pmg.len(), "piece {k} indices out of range");
            let ix: Vec<u32> = pmg[index_at..index_at + 2 * index_count].chunks_exact(2).map(|b| u32::from(u16::from_le_bytes([b[0], b[1]]))).collect();
            let before = tris.len();
            tris.extend(ix.chunks_exact(3).filter(|t| t.iter().all(|&i| (i as usize) < vertex_count)).map(|t| [t[0] + base, t[1] + base, t[2] + base]));
            mats.resize(tris.len() - before + mats.len(), u32_at(pmg, q + 16)?);
        }
    }
    Ok((points, tris, mats))
}

const PMG_MAGIC: u32 = u32::from_le_bytes([0x15, b'g', b'm', b'P']);
const PMG_PART: usize = 24;
const PMG_PIECE: usize = 100;
const PMG_BONE: usize = 200;

/// The skeleton of a `.pmg` (empty for a rigid model).
pub fn skeleton(pmg: &[u8]) -> Result<Vec<Bone>> {
    ensure!(u32_at(pmg, 0)? == PMG_MAGIC, "not a 0x15 pmg");
    let (count, off) = (u32_at(pmg, 0x0c)? as usize, u32_at(pmg, 0x48)? as usize);
    ensure!(count <= pmg.len() / PMG_BONE, "bone count {count} does not fit the file");
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = off + i * PMG_BONE;
        let fs = |at: usize, n: usize| (0..n).map(|k| f32_at(pmg, o + at + 4 * k)).collect::<Result<Vec<f32>>>();
        let r = fs(152, 4)?;
        let parent = *pmg.get(o + 196).ok_or_else(|| anyhow!("bone {i} cut short"))? as usize;
        out.push(Bone {
            name: crate::token_text(u64_at(pmg, o)?),
            matrix: fs(8, 16)?.try_into().unwrap(),
            matrix_inverse: fs(72, 16)?.try_into().unwrap(),
            rotation: [r[1], r[2], r[3], r[0]],
            translation: f32x3(pmg, o + 168)?,
            scale: f32x3(pmg, o + 180)?,
            sign: f32_at(pmg, o + 192)?,
            parent: (parent != i && parent < count).then_some(parent),
        });
    }
    Ok(out)
}

impl Model {
    /// Parses a `.pmg` (version 0x15) with its descriptor.
    pub fn parse(path: &str, pmd: &[u8], pmg: &[u8]) -> Result<Self> {
        let desc = Descriptor::parse(pmd).with_context(|| format!("{path} (pmd)"))?;
        ensure!(u32_at(pmg, 0)? == PMG_MAGIC, "{path}: not a 0x15 pmg ({:#x})", u32_at(pmg, 0)?);
        let piece_count = u32_at(pmg, 4)? as usize;
        let part_count = u32_at(pmg, 8)? as usize;
        let part_off = u32_at(pmg, 0x4c)? as usize;
        let piece_off = u32_at(pmg, 0x54)? as usize;
        let index_off = u32_at(pmg, 0x68)? as usize;
        let index_size = u32_at(pmg, 0x6c)? as usize;
        ensure!(index_off + index_size <= pmg.len(), "{path}: index pool out of range");
        let mut m = Model {
            path: path.to_string(),
            desc,
            min: f32x3(pmg, 0x30)?,
            max: f32x3(pmg, 0x3c)?,
            bones: skeleton(pmg)?,
            ..Default::default()
        };
        ensure!(piece_count <= pmg.len() / PMG_PIECE, "{path}: piece count {piece_count} does not fit the file");
        let mut piece_part = vec![0usize; piece_count];
        for i in 0..part_count {
            let p = part_off + i * PMG_PART;
            m.part_names.push(u64_at(pmg, p)?);
            let (n, first) = (u32_at(pmg, p + 8)? as usize, u32_at(pmg, p + 12)? as usize);
            for k in first..first + n {
                if let Some(s) = piece_part.get_mut(k) {
                    *s = i;
                }
            }
        }
        for (i, &part) in piece_part.iter().enumerate() {
            let p = piece_off + i * PMG_PIECE;
            let index_count = u32_at(pmg, p)? as usize;
            let vertex_count = u32_at(pmg, p + 4)? as usize;
            let uv_count = u32_at(pmg, p + 12)?;
            let material = u32_at(pmg, p + 16)? as usize;
            let stride = u32_at(pmg, p + 0x3c)? as usize;
            let streams: Vec<i32> = (0..8).map(|s| i32_at(pmg, p + 0x40 + 4 * s)).collect::<Result<_>>()?;
            let index_at = u32_at(pmg, p + 0x60)? as usize;
            // Collision pieces have no uv stream: nothing to draw. Road
            // templates keep collision in a `coll` part that still has uvs.
            if streams[0] < 0 || streams[1] < 0 || streams[2] < 0 || uv_count == 0 {
                continue;
            }
            if m.part_names.get(part).is_some_and(|&n| is_collision_part(n)) {
                continue;
            }
            let (sp, sn, su) = (streams[0] as usize, streams[1] as usize, streams[2] as usize);
            let end = sp.max(sn).max(su) + vertex_count.saturating_sub(1) * stride + 12;
            ensure!(end <= pmg.len(), "{path}: piece {i} vertices out of range");
            // A zero stride passes the range check for any count: billions of copies of one vertex.
            ensure!(stride > 0 || vertex_count <= 1, "{path}: piece {i} has {vertex_count} vertices and stride 0");
            let mut piece = Piece { part, material, uv_mask: u32_at(pmg, p + 8)?, ..Default::default() };
            for v in 0..vertex_count {
                piece.positions.push(f32x3(pmg, sp + v * stride)?);
                piece.normals.push(f32x3(pmg, sn + v * stride)?);
                piece.uvs.push([f32_at(pmg, su + v * stride)?, f32_at(pmg, su + v * stride + 4)?]);
                // UV sets follow each other in the texcoord stream, 8 bytes each. The
                // colour stream (stream 3) is four bytes, red first (ConverterPIX
                // `pmg_0x15.h`: `m_vert_color_offset`, `m_texcoord_width`).
                let at = su + v * stride;
                if uv_count >= 2 && at + 16 <= pmg.len() {
                    piece.uv1.push([f32_at(pmg, at + 8)?, f32_at(pmg, at + 12)?]);
                }
                if uv_count >= 3 && at + 24 <= pmg.len() {
                    piece.uv2.push([f32_at(pmg, at + 16)?, f32_at(pmg, at + 20)?]);
                }
                let n = (piece.uv_mask >> 24 & 0xF) as usize;
                if n >= 2 && n < uv_count as usize && at + 8 * n + 8 <= pmg.len() {
                    piece.uv_nmap.push([f32_at(pmg, at + 8 * n)?, f32_at(pmg, at + 8 * n + 4)?]);
                }
                if streams[3] >= 0 {
                    let c = streams[3] as usize + v * stride;
                    if let Some(c) = pmg.get(c..c + 4) {
                        piece.colors.push([c[0], c[1], c[2], c[3]]);
                    }
                }
                // Skin streams 6 and 7: four bone indexes and four weights, one byte each, low byte
                // first (ConverterPIX `model.cpp`, `loadModel0x15`).
                if streams[6] >= 0 && streams[7] >= 0 {
                    let (bi, bw) = (streams[6] as usize + v * stride, streams[7] as usize + v * stride);
                    if let (Some(i), Some(w)) = (pmg.get(bi..bi + 4), pmg.get(bw..bw + 4)) {
                        piece.bone_index.push([i[0], i[1], i[2], i[3]]);
                        piece.bone_weight.push([w[0], w[1], w[2], w[3]]);
                    }
                }
            }
            ensure!(index_at + 2 * index_count <= pmg.len(), "{path}: piece {i} indices out of range");
            piece.indices = pmg[index_at..index_at + 2 * index_count]
                .chunks_exact(2)
                .map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])))
                .collect::<Vec<u32>>()
                // A triangle with a corner past the vertices is dropped whole; dropping single
                // indices would shift every later triangle by one corner.
                .chunks_exact(3)
                .filter(|t| t.iter().all(|&ix| (ix as usize) < vertex_count))
                .flatten()
                .copied()
                .collect();
            if !piece.indices.is_empty() {
                m.pieces.push(piece);
            }
        }
        Ok(m)
    }

    /// Reads `<stem>.pmd` and `<stem>.pmg` through the file system.
    pub fn load(vfs: &Vfs, pmd: &str) -> Result<Self> {
        let stem = pmd.trim_end_matches(".pmd");
        let pmg = format!("{stem}.pmg");
        Self::parse(pmd, &vfs.read(pmd)?, &vfs.read(&pmg).with_context(|| pmg.clone())?)
    }

    pub fn look_index(&self, look: u64) -> usize {
        self.desc.looks.iter().position(|&l| l == look).unwrap_or(0)
    }

    pub fn variant_index(&self, variant: u64) -> usize {
        self.desc.variants.iter().position(|&v| v == variant).unwrap_or(0)
    }

    /// Whether `part` shows in `variant`.
    pub fn shows(&self, variant: usize, part: usize) -> bool {
        self.desc.visible.get(variant).and_then(|v| v.get(part)).copied().unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// A one-part, one-piece pmg with three vertices (stride 32: position, normal, uv) and `indices`.
    fn pmg(indices: &[u16]) -> Vec<u8> {
        let (part, piece, verts) = (0x70, 0x88, 0xEC);
        let index_at = verts + 3 * 32;
        let mut b = vec![0u8; index_at + 2 * indices.len()];
        put(&mut b, 0, PMG_MAGIC);
        put(&mut b, 4, 1);
        put(&mut b, 8, 1);
        put(&mut b, 0x4c, part as u32);
        put(&mut b, 0x54, piece as u32);
        b[part..part + 8].copy_from_slice(&crate::token("a").to_le_bytes());
        put(&mut b, part + 8, 1);
        put(&mut b, piece, indices.len() as u32);
        put(&mut b, piece + 4, 3);
        put(&mut b, piece + 12, 1);
        put(&mut b, piece + 0x3c, 32);
        for s in 0..8 {
            let v = match s {
                0 => verts as i32,
                1 => verts as i32 + 12,
                2 => verts as i32 + 24,
                _ => -1,
            };
            put(&mut b, piece + 0x40 + 4 * s, v as u32);
        }
        put(&mut b, piece + 0x60, index_at as u32);
        for (k, i) in indices.iter().enumerate() {
            b[index_at + 2 * k..index_at + 2 * k + 2].copy_from_slice(&i.to_le_bytes());
        }
        b
    }

    fn pmd() -> Vec<u8> {
        let mut d = vec![0u8; 64];
        put(&mut d, 0, 4);
        d
    }

    /// One bad index drops its whole triangle; the triangles after it keep their corners.
    #[test]
    fn bad_index_drops_its_triangle_only() {
        let m = Model::parse("t", &pmd(), &pmg(&[0, 1, 9, 2, 1, 0])).unwrap();
        assert_eq!(m.pieces[0].indices, [2, 1, 0]);
    }

    /// A piece count no file could hold is an error, not a giant allocation.
    #[test]
    fn huge_piece_count_is_an_error() {
        let mut b = pmg(&[0, 1, 2]);
        put(&mut b, 4, u32::MAX);
        assert!(Model::parse("t", &pmd(), &b).is_err());
    }

    /// A bone count no file could hold is an error, not a giant allocation.
    #[test]
    fn huge_bone_count_is_an_error() {
        let mut b = pmg(&[0, 1, 2]);
        put(&mut b, 0x0c, u32::MAX);
        assert!(skeleton(&b).is_err());
    }
}
