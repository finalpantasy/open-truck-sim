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

// ---------------------------------------------------------------------------------------------------------------
// Collision groups, substances and no-collision flags (spec roads-complete R6.2, R6.3, R6.5, R6.7).
// Status INCOMPLETE: the part-name list is the editor's (O8), collision on banked roads is O6, terrain triangle
// selection is O7. Only settled rules are here.
// ---------------------------------------------------------------------------------------------------------------

/// `game_substance` names in the order of `/material/material.db` (R6.5); the index is the substance id.
pub const SUBSTANCES: [&str; 20] = [
    "static", "road", "road_snow", "dirt", "snow", "grass", "road_dirt", "invis", "ice", "metal", "rubber", "rumble_stripe", "plastic", "glass", "wood", "soft", "road_smooth", "road_coarse", "gravel",
    "concrete",
];

/// Substance id of a material's `substance` line; a material without one is 0 (static); an unknown name is 0 as well.
pub fn substance_id(name: Option<&str>) -> u8 {
    name.and_then(|n| SUBSTANCES.iter().position(|s| *s == n.trim().trim_matches('"'))).unwrap_or(0) as u8
}

/// Collision group of a piece (R6.3): `invis` -> 3, else 1.
pub fn group_of(substance: u8) -> u8 {
    if SUBSTANCES[substance as usize % SUBSTANCES.len()] == "invis" {
        3
    } else {
        1
    }
}

/// Collision group of a Buildings item piece (R6.3): the item's first definition byte makes the whole item group 3
/// (and `invis`), the second makes it group 16; otherwise the piece's substance decides. Both bytes set is not
/// stated by the spec: `None`.
pub fn buildings_group(first_byte: bool, second_byte: bool, substance: u8) -> Option<u8> {
    match (first_byte, second_byte) {
        (true, true) => None,
        (true, false) => Some(3),
        (false, true) => Some(16),
        (false, false) => Some(group_of(substance)),
    }
}

/// Collision group of a sign (R6.3): static signs 1, dynamic signs 2.
pub fn sign_group(dynamic: bool) -> u8 {
    if dynamic {
        2
    } else {
        1
    }
}

/// Whether a shape of group `a` collides with one of group `b` (R6.3 pair matrix, one direction). Given: group 1 hits
/// 1, 2, 5 to 15, 17, 18, 20; group 3 hits 6, 8, 20; truck body 6 and cabin 7 never hit each other. Any other row
/// is not in the spec: `None`.
pub fn hits(a: u8, b: u8) -> Option<bool> {
    match (a, b) {
        (1, _) => Some(matches!(b, 1 | 2 | 5..=15 | 17 | 18 | 20)),
        (3, _) => Some(matches!(b, 6 | 8 | 20)),
        (6, 7) | (7, 6) => Some(false),
        _ => None,
    }
}

/// Whether wheels query a group: groups 1 and 2 only (R6.3).
pub fn wheel_ground(group: u8) -> bool {
    matches!(group, 1 | 2)
}

/// Item kinds that carry a "no collision" flag bit (R6.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Curve,
    Sign,
    Road,
    Prefab,
    Terrain,
    Buildings,
    Model,
}

/// Whether an item of `kind` with these header flags builds collision (R6.7): Curve bits 2 and 20, Sign bit 30, Road
/// bit 26, Prefab bit 2, Terrain bit 9, Buildings bit 3, Model bit 13 (the last five from format notes, honored as data).
pub fn builds_collision(kind: Kind, flags: u32) -> bool {
    let mask = match kind {
        Kind::Curve => NO_COLLISION | LOW_DETAIL,
        Kind::Sign => 1 << 30,
        Kind::Road => 1 << 26,
        Kind::Prefab => 1 << 2,
        Kind::Terrain => 1 << 9,
        Kind::Buildings => 1 << 3,
        Kind::Model => 1 << 13,
    };
    flags & mask == 0
}

/// The collision-part name list of R6.2 (the editor's list; the engine's own test is open, O8): `coll`, `coll_*`,
/// `collpart*`, `collp*`, and on curves `*_c`, `*col`, `col5`, `col15`, `*_col`.
pub fn is_collision_part(name: &str, on_curve: bool) -> bool {
    if name == "coll" || name.starts_with("coll_") || name.starts_with("collp") {
        return true;
    }
    on_curve && (name.ends_with("_c") || name.ends_with("col") || name == "col5" || name == "col15" || name.ends_with("_col"))
}

#[cfg(test)]
mod rule_tests {
    use super::*;

    #[test]
    fn r6_5_substance_order() {
        assert_eq!(substance_id(None), 0);
        assert_eq!(substance_id(Some("road")), 1);
        assert_eq!(substance_id(Some("invis")), 7);
        assert_eq!(substance_id(Some("rumble_stripe")), 11);
        assert_eq!(substance_id(Some("\"concrete\"")), 19);
        assert_eq!(substance_id(Some("nonsense")), 0);
        assert_eq!(SUBSTANCES.len(), 20);
    }

    #[test]
    fn r6_3_groups_and_pair_matrix() {
        assert_eq!(group_of(substance_id(Some("invis"))), 3);
        assert_eq!(group_of(substance_id(Some("road"))), 1);
        assert_eq!(group_of(substance_id(None)), 1);
        for b in [1, 2, 5, 9, 15, 17, 18, 20] {
            assert!(hits(1, b) == Some(true), "group 1 hits {b}");
        }
        for b in [3, 4, 16, 19, 0] {
            assert!(hits(1, b) == Some(false), "group 1 must not hit {b}");
        }
        for b in [6, 8, 20] {
            assert!(hits(3, b) == Some(true));
        }
        assert!(hits(3, 1) == Some(false) && hits(3, 7) == Some(false));
        assert_eq!(hits(6, 7), Some(false));
        assert_eq!(hits(2, 1), None);
        assert_eq!(hits(16, 6), None);
        assert_eq!(buildings_group(true, false, 0), Some(3));
        assert_eq!(buildings_group(false, true, 0), Some(16));
        assert_eq!(buildings_group(true, true, 0), None);
        assert_eq!(buildings_group(false, false, 7), Some(3));
        assert_eq!((sign_group(false), sign_group(true)), (1, 2));
        assert!(wheel_ground(1) && wheel_ground(2) && !wheel_ground(3));
    }

    #[test]
    fn r6_7_no_collision_bits() {
        assert!(builds_collision(Kind::Curve, 0));
        assert!(!builds_collision(Kind::Curve, 1 << 2) && !builds_collision(Kind::Curve, 1 << 20));
        assert!(!builds_collision(Kind::Sign, 1 << 30) && builds_collision(Kind::Sign, 1 << 2));
        assert!(!builds_collision(Kind::Road, 1 << 26));
        assert!(!builds_collision(Kind::Prefab, 1 << 2));
        assert!(!builds_collision(Kind::Terrain, 1 << 9));
        assert!(!builds_collision(Kind::Buildings, 1 << 3));
        assert!(!builds_collision(Kind::Model, 1 << 13));
        assert!(builds_collision(Kind::Model, 1 << 12));
    }

    #[test]
    fn r6_2_collision_part_names() {
        for n in ["coll", "coll_rmb", "collpart1", "collp2"] {
            assert!(is_collision_part(n, false), "{n}");
        }
        for n in ["center1_c", "startcol", "col5", "col15", "end_col"] {
            assert!(is_collision_part(n, true) && !is_collision_part(n, false), "{n}");
        }
        assert!(!is_collision_part("vis", true) && !is_collision_part("center1", true));
    }
}
