//! Static collision of Curve items (spec `item-collision-and-curves.md` 11.4, 11.2, 11.3).
//!
//! A curve item makes collision from the model parts that mark collision pieces, bent along the curve like the
//! visible parts, when its item flags bit 2 ("no collision") and bit 20 ("low detail") are clear, and only for its
//! first generated block (ours: the first sub-curve in use). The shapes are static map shapes (group 1): they stop
//! the truck's body and cabin and are wheel ground, unless the piece's material has substance `invis` (group 3:
//! the body only, never a wheel).
//!
//! Which collision part goes with a laid part: the part named like it with `_c` added (6,517 `center*_c`, 2,299
//! `start*_c`, 2,265 `end*_c` in the census of every curve def), else with `col` or `_col` added (`startcol`,
//! `endcol`). The measured example of 11.4 (a fence item of `start1` and 12 `center1` gave `start1_c` and 12
//! `center1_c`) fits this pairing; the engine's own name test was not read [inferred].
//!
//! The pieces are bent on the CPU when the sector is built and kept in the sector package ([`CollSet`]) in sector
//! coordinates; `collide.rs` turns each into one placed shape.

use std::collections::HashMap;

use glam::DVec3;
use wts_formats::model::Model;

/// Curve item flag: no collision (spec 11.4, 11.5).
pub(crate) const NO_COLLISION: u32 = 1 << 2;
/// Curve item flag: low detail; no collision either (spec 11.4).
pub(crate) const LOW_DETAIL: u32 = 1 << 20;

/// Whether a curve item with these header flags builds collision.
pub(crate) fn solid(item_flags: u32) -> bool {
    item_flags & (NO_COLLISION | LOW_DETAIL) == 0
}

/// The collision twin of each part of `m` that has one: part token to twin token.
pub(crate) fn twins(m: &Model) -> HashMap<u64, u64> {
    let names: HashMap<String, u64> = m.part_names.iter().map(|t| (wts_formats::token_text(*t), *t)).collect();
    let mut out = HashMap::new();
    for (text, token) in &names {
        if let Some(twin) = ["_c", "col", "_col"].iter().find_map(|s| names.get(&format!("{text}{s}"))) {
            out.insert(*token, *twin);
        }
    }
    out
}

/// Collision triangles of the curve items of one build, world coordinates; two shapes per item at most (solid and
/// `invis`).
#[derive(Default)]
pub(crate) struct CurveColl {
    pub(crate) shapes: Vec<Shape>,
}

#[derive(Default)]
pub(crate) struct Shape {
    pub(crate) points: Vec<DVec3>,
    pub(crate) tris: Vec<[u32; 3]>,
    pub(crate) invis: bool,
}

impl Shape {
    pub(crate) fn add(&mut self, points: impl IntoIterator<Item = DVec3>, indices: &[u32]) {
        let base = self.points.len() as u32;
        let before = self.points.len();
        self.points.extend(points);
        let n = (self.points.len() - before) as u32;
        self.tris.extend(indices.chunks_exact(3).filter(|t| t.iter().all(|&i| i < n)).map(|t| [t[0] + base, t[1] + base, t[2] + base]));
    }
}

/// The curve collision of a sector package: sector-local points, triangles, and per shape
/// `[first triangle, triangle count, invis]`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CollSet {
    pub points: Vec<[f32; 3]>,
    pub tris: Vec<[u32; 3]>,
    pub shapes: Vec<[u32; 3]>,
}

impl CollSet {
    pub(crate) fn of(c: CurveColl, origin: DVec3) -> CollSet {
        let mut out = CollSet::default();
        for s in c.shapes.into_iter().filter(|s| !s.tris.is_empty()) {
            let base = out.points.len() as u32;
            out.points.extend(s.points.iter().map(|p| (*p - origin).as_vec3().to_array()));
            out.shapes.push([out.tris.len() as u32, s.tris.len() as u32, u32::from(s.invis)]);
            out.tris.extend(s.tris.iter().map(|t| t.map(|i| i + base)));
        }
        out
    }

    /// Whether every index is in range (a cache file check).
    pub(crate) fn whole(&self) -> bool {
        let n = self.points.len() as u32;
        self.tris.iter().all(|t| t.iter().all(|&i| i < n)) && self.shapes.iter().all(|s| s[0] as usize + s[1] as usize <= self.tris.len())
    }

    /// Shape `i`: its points and triangles, indices from 0.
    pub fn shape(&self, i: usize) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, bool) {
        let [first, count, invis] = self.shapes[i];
        let tris = &self.tris[first as usize..(first + count) as usize];
        let lo = tris.iter().flatten().copied().min().unwrap_or(0);
        let hi = tris.iter().flatten().copied().max().map_or(0, |h| h + 1);
        (self.points[lo as usize..hi as usize].to_vec(), tris.iter().map(|t| t.map(|i| i - lo)).collect(), invis != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_follows_bits_2_and_20() {
        assert!(solid(0));
        assert!(solid(1 << 21));
        assert!(!solid(1 << 2));
        assert!(!solid(1 << 20));
    }

    #[test]
    fn sets_keep_shapes_apart() {
        let mut c = CurveColl::default();
        let mut a = Shape::default();
        a.add([DVec3::new(10.0, 0.0, 0.0), DVec3::new(11.0, 0.0, 0.0), DVec3::new(10.0, 1.0, 0.0)], &[0, 1, 2, 0, 1, 7]);
        let mut b = Shape { invis: true, ..Default::default() };
        b.add([DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z], &[0, 1, 2, 1, 2, 3]);
        c.shapes.extend([a, b, Shape::default()]);
        let set = CollSet::of(c, DVec3::new(10.0, 0.0, 0.0));
        assert!(set.whole());
        assert_eq!(set.shapes.len(), 2);
        let (p, t, invis) = set.shape(0);
        assert_eq!((p.len(), t, invis), (3, vec![[0, 1, 2]], false));
        assert_eq!(p[0], [0.0, 0.0, 0.0]);
        let (p, t, invis) = set.shape(1);
        assert_eq!((p.len(), t.len(), invis), (4, 2, true));
        assert_eq!(p[0], [-10.0, 0.0, 0.0]);
    }
}
