//! Collision of a model: the `.pmc` (version 6) that sits next to a `.pmd`.
//!
//! Source (public): mwl4's ConverterPIX, `structs/pmc.h` and
//! `model/collision.cpp`. The layout it describes:
//!
//! - header, 40 bytes: version, look count, variant count, material count,
//!   piece count, then the offsets of looks, variants, materials, pieces and
//!   the variant definitions;
//! - a piece, 16 bytes: index count, vertex count, vertex offset, face offset
//!   (vertices are 3 floats, faces are 3 `u16` into the piece's own vertices);
//! - a variant: an 8-byte name token, and in the definition table one `u32`
//!   file offset of that variant's chain of shapes;
//! - a shape record, 36 bytes in common: type, record size, alias, weight,
//!   name token, position; the record size tells the kind and is the stride
//!   to the next record, and a size of -1 ends the chain. Sphere (40 bytes)
//!   adds a radius. Convex (56), cylinder (60) and box (64) add a rotation
//!   (w x y z) and then the piece number, radius and depth, or the size.
//!
//! What that source does not say, and what `collide_survey` in `wts-world`
//! measured against the visible models: a box's size is its full extent, a
//! cylinder's axis is the shape's own Z, and a convex piece's vertices are in
//! the shape's own frame (position and rotation apply to them).

use anyhow::{Context, Result, bail, ensure};

use crate::vfs::Vfs;

const VERSION: usize = 6;
/// The shape record's type word for a capsule (1 box, 2 sphere, 3 cylinder, 7 capsule, 8 convex piece).
const CAPSULE: usize = 7;

/// The form of one shape.
#[derive(Debug, Clone, PartialEq)]
pub enum Form {
    /// Full extent along the shape's own axes.
    Box { size: [f32; 3] },
    Sphere { radius: f32 },
    /// Axis along the shape's own Z, `depth` long, centred.
    Cylinder { radius: f32, depth: f32 },
    /// Axis along the shape's own Z: a cylinder `depth` long with a half sphere of `radius` on each end
    /// (type word 7; the record has the cylinder's size, so only the type word tells them apart).
    Capsule { radius: f32, depth: f32 },
    /// Convex piece `piece` of the file.
    Convex { piece: usize },
}

/// One collision shape, in the model's frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub name: String,
    pub position: [f32; 3],
    /// Rotation as a quaternion (x, y, z, w). Identity for a sphere.
    pub rotation: [f32; 4],
    pub form: Form,
}

/// A convex piece: points and triangles, in its shape's own frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Piece {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u16; 3]>,
}

/// Everything a `.pmc` holds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Collision {
    /// Variant names with the shapes each one has.
    pub variants: Vec<(String, Vec<Shape>)>,
    pub pieces: Vec<Piece>,
}

impl Collision {
    /// The z range (min, max) of the axis-aligned bounds of every shape of variant `variant`, each shape posed
    /// by its position and rotation (enforcement.md 9.19.3: box halved, capsule and cylinder along the
    /// shape's own z, convex piece by its vertices). None when the variant has no shape.
    pub fn z_bounds(&self, variant: &str) -> Option<(f32, f32)> {
        let (_, shapes) = self.variants.iter().find(|(n, _)| n == variant)?;
        let mut out: Option<(f32, f32)> = None;
        for s in shapes {
            let (x, y, z, w) = (s.rotation[0], s.rotation[1], s.rotation[2], s.rotation[3]);
            // Third row of the rotation matrix: the world z of a local point.
            let row = [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)];
            let corners: Vec<[f32; 3]> = match &s.form {
                Form::Box { size } => (0..8).map(|k| [0, 1, 2].map(|a| if k >> a & 1 == 0 { -size[a] / 2.0 } else { size[a] / 2.0 })).collect(),
                Form::Sphere { radius } => (0..8).map(|k| [0, 1, 2].map(|a| if k >> a & 1 == 0 { -radius } else { *radius })).collect(),
                Form::Cylinder { radius, depth } => (0..8).map(|k| [if k & 1 == 0 { -radius } else { *radius }, if k & 2 == 0 { -radius } else { *radius }, if k & 4 == 0 { -depth / 2.0 } else { depth / 2.0 }]).collect(),
                Form::Capsule { radius, depth } => (0..8).map(|k| [if k & 1 == 0 { -radius } else { *radius }, if k & 2 == 0 { -radius } else { *radius }, if k & 4 == 0 { -(depth / 2.0 + radius) } else { depth / 2.0 + radius }]).collect(),
                Form::Convex { piece } => self.pieces.get(*piece).map(|p| p.vertices.clone()).unwrap_or_default(),
            };
            for c in corners {
                let wz = row[0] * c[0] + row[1] * c[1] + row[2] * c[2] + s.position[2];
                out = Some(out.map_or((wz, wz), |(a, b)| (a.min(wz), b.max(wz))));
            }
        }
        out
    }
}

fn u32_at(b: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(b.get(at..at + 4).context("pmc cut short")?.try_into()?) as usize)
}

fn f32_at(b: &[u8], at: usize) -> Result<f32> {
    Ok(f32::from_le_bytes(b.get(at..at + 4).context("pmc cut short")?.try_into()?))
}

fn token_at(b: &[u8], at: usize) -> Result<String> {
    Ok(crate::token_text(u64::from_le_bytes(b.get(at..at + 8).context("pmc cut short")?.try_into()?)))
}

/// Reads a `.pmc`.
pub fn parse(b: &[u8]) -> Result<Collision> {
    ensure!(u32_at(b, 0)? == VERSION, "pmc version {} (6 is read)", u32_at(b, 0)?);
    let (variant_count, piece_count) = (u32_at(b, 8)?, u32_at(b, 16)?);
    let (variant_off, piece_off, def_off) = (u32_at(b, 24)?, u32_at(b, 32)?, u32_at(b, 36)?);
    ensure!(variant_count < 4096 && piece_count < 65536, "pmc counts out of range");
    let mut pieces = Vec::with_capacity(piece_count);
    for i in 0..piece_count {
        let p = piece_off + i * 16;
        let (indices, verts, vert_off, face_off) = (u32_at(b, p)?, u32_at(b, p + 4)?, u32_at(b, p + 8)?, u32_at(b, p + 12)?);
        let v: &[u8] = b.get(vert_off..vert_off + verts * 12).context("pmc piece vertices cut short")?;
        let f: &[u8] = b.get(face_off..face_off + indices / 3 * 6).context("pmc piece faces cut short")?;
        let vertices = v.chunks_exact(12).map(|c| [0, 4, 8].map(|k| f32::from_le_bytes(c[k..k + 4].try_into().unwrap()))).collect();
        let triangles = f.chunks_exact(6).map(|c| [0, 2, 4].map(|k| u16::from_le_bytes(c[k..k + 2].try_into().unwrap()))).filter(|t: &[u16; 3]| t.iter().all(|&i| (i as usize) < verts)).collect();
        pieces.push(Piece { vertices, triangles });
    }
    let mut variants = Vec::with_capacity(variant_count);
    for i in 0..variant_count {
        let name = token_at(b, variant_off + i * 8)?;
        let mut at = u32_at(b, def_off + i * 4)?;
        let mut shapes = Vec::new();
        loop {
            let size = u32_at(b, at + 4)?;
            if size == u32::MAX as usize {
                break;
            }
            let f = |k: usize| f32_at(b, at + 4 * k);
            let position = [f(6)?, f(7)?, f(8)?];
            let rotation = if size == 40 { [0.0, 0.0, 0.0, 1.0] } else { [f(10)?, f(11)?, f(12)?, f(9)?] };
            let form = match size {
                40 => Form::Sphere { radius: f(9)? },
                56 => {
                    let piece = u32_at(b, at + 52)?;
                    ensure!(piece < pieces.len(), "pmc convex shape names piece {piece} of {}", pieces.len());
                    Form::Convex { piece }
                }
                60 if u32_at(b, at)? == CAPSULE => Form::Capsule { radius: f(13)?, depth: f(14)? },
                60 => Form::Cylinder { radius: f(13)?, depth: f(14)? },
                64 => Form::Box { size: [f(13)?, f(14)?, f(15)?] },
                other => bail!("pmc shape record of {other} bytes"),
            };
            shapes.push(Shape { name: token_at(b, at + 16)?, position, rotation, form });
            ensure!(shapes.len() < 65536, "pmc shape chain does not end");
            at += size;
        }
        variants.push((name, shapes));
    }
    Ok(Collision { variants, pieces })
}

/// The path of the collision file of the model at `pmd`.
pub fn path_of(pmd: &str) -> String {
    format!("{}.pmc", pmd.trim_start_matches('/').trim_end_matches(".pmd"))
}

/// Collision of the model at `pmd` (the `.pmc` next to it), or None when the
/// model ships without one.
pub fn load(vfs: &Vfs, pmd: &str) -> Result<Option<Collision>> {
    let pmc = path_of(pmd);
    if !vfs.contains(&pmc) {
        return Ok(None);
    }
    parse(&vfs.read(&pmc).with_context(|| pmc.clone())?).with_context(|| pmc.clone()).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put32(b: &mut [u8], at: usize, value: u32) {
        b[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn box_file() -> Vec<u8> {
        let mut b = vec![0u8; 182];
        for (at, value) in [(0, 6), (8, 1), (16, 1), (24, 40), (32, 48), (36, 64)] {
            put32(&mut b, at, value);
        }
        b[40..48].copy_from_slice(&crate::token("default").to_le_bytes());
        for (at, value) in [(48, 3), (52, 3), (56, 140), (60, 176), (64, 68), (72, 64)] {
            put32(&mut b, at, value);
        }
        b[84..92].copy_from_slice(&crate::token("body").to_le_bytes());
        for (i, value) in [1.0f32, 2.0, 3.0, 1.0, 0.0, 0.0, 0.0, 4.0, 5.0, 6.0].into_iter().enumerate() {
            b[92 + i * 4..96 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        put32(&mut b, 136, u32::MAX);
        for (i, value) in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0].into_iter().enumerate() {
            b[140 + i * 4..144 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        for (i, value) in [0u16, 1, 2].into_iter().enumerate() {
            b[176 + i * 2..178 + i * 2].copy_from_slice(&value.to_le_bytes());
        }
        b
    }

    #[test]
    fn reads_generated_box_and_piece() {
        let parsed = parse(&box_file()).unwrap();
        assert_eq!(parsed.pieces[0].triangles, vec![[0, 1, 2]]);
        assert_eq!(parsed.pieces[0].vertices[2], [0.0, 1.0, 0.0]);
        let (variant, shapes) = &parsed.variants[0];
        assert_eq!(variant, "default");
        assert_eq!(shapes[0].name, "body");
        assert_eq!(shapes[0].position, [1.0, 2.0, 3.0]);
        assert_eq!(shapes[0].rotation, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(shapes[0].form, Form::Box { size: [4.0, 5.0, 6.0] });
    }

    /// Tractor lengths of enforcement.md 9.20.2 (Lz = z max - z min over the chassis and cabin variants).
    #[test]
    #[ignore = "reads the player's install"]
    fn tractor_lengths_from_the_install() -> anyhow::Result<()> {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let vfs = crate::vfs::Vfs::open(std::path::Path::new(&game))?;
        let sii = String::from_utf8_lossy(&vfs.read("def/vehicle/truck/peterbilt.579/chassis/long.sii")?).into_owned();
        println!("{}", sii.lines().filter(|l| l.contains("collision")).collect::<Vec<_>>().join("
"));
        let path = sii.lines().find_map(|l| l.split('"').nth(1).filter(|_| l.contains("collision"))).unwrap_or("").trim_start_matches('/').to_string();
        let c579 = parse(&vfs.read(&path)?)?;
        for v in c579.variants.iter().map(|v| v.0.as_str()) {
            println!("579 {v}: {:?}", c579.z_bounds(v));
        }
        for (variants, name) in [(["chs_long", "cab_c"], "579 long"), (["chs_6x2_sh", "cab_a"], "579 day cab")] {
            let r: Vec<_> = variants.iter().filter_map(|v| c579.z_bounds(v)).collect();
            let (lo, hi) = (r.iter().map(|b| b.0).fold(f32::MAX, f32::min), r.iter().map(|b| b.1).fold(f32::MIN, f32::max));
            println!("{name}: z {lo:.3} to {hi:.3}, Lz {:.3}", hi - lo);
        }
        Ok(())
    }

    #[test]
    fn rejects_truncation_and_unknown_shape() {
        assert!(parse(&box_file()[..100]).is_err());
        let mut bad = box_file();
        put32(&mut bad, 72, 48);
        assert!(parse(&bad).is_err());
    }
}
