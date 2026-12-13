//! What the UI map draws of a prefab: strokes between neighbouring map points and filled
//! four-corner polygons, from the prefab descriptor's map points (spec gps-map-draw.md P1 to P3,
//! in the private RE tree). Record layout and flag fields: SCS Blender Tools `exp/pip/map_point.py`
//! and `consts.py` (map point visual and navigation flags), ts-map `TsPrefab.cs`.
//!
//! Rules (behaviour only):
//! - P1 a point whose navigation flags' low byte is 0xFF is not drawn;
//! - P3 a point whose road size field (visual bits 8-11) is 0xD00 starts a polygon of four corners:
//!   from it, each next corner is the current one's first neighbour, or its second when the first is
//!   the corner just left; the four corners are not drawn again (as strokes or polygons);
//! - P1 every other point draws one stroke to each neighbour, point 0 to all of them and any other
//!   point only to neighbours with a higher index;
//! - P2 an auto-size point (size field 0xE00) takes its width from the road items at its control node
//!   when its navigation flags have 0x100 and a road joins that node, else from the size and offset
//!   of its 1-lane neighbours (see [`auto_size`]).

use wts_formats::ppd::MapPoint;

use crate::{MapLine, MapPoly, NO_MAP_LOOK};

/// Road size field of the visual flags.
pub const SIZE_MASK: u32 = 0xF00;
/// Road offset field of the visual flags.
pub const OFFSET_MASK: u32 = 0xF000;
pub const SIZE_POLYGON: u32 = 0xD00;
pub const SIZE_AUTO: u32 = 0xE00;
/// Navigation flag: the point lies at a control node that joins a road.
pub const NAV_AT_ROAD: u32 = 0x100;

/// P2 for an auto-size point with no road at its node: size 0x100 and offset 0, raised to the size and
/// offset of every neighbour whose size field has none of the bits 0xE00 and is not below the size and
/// offset found so far. Returns the size and offset fields.
pub fn auto_size(points: &[MapPoint], p: &MapPoint) -> (u32, u32) {
    let (mut size, mut offset) = (0x100, 0);
    for &j in &p.neighbours[..usize::from(p.count)] {
        let Some(f) = points.get(j as usize).map(|q| q.visual) else { continue };
        if f & 0xE00 == 0 && f & SIZE_MASK >= size && f & OFFSET_MASK >= offset {
            (size, offset) = (f & SIZE_MASK, f & OFFSET_MASK);
        }
    }
    (size, offset)
}

/// The visual flags and road looks an end of a stroke keeps (P2): the size and offset fields
/// resolved, the other bits as stored.
fn end_of(points: &[MapPoint], p: &MapPoint, looks_at: &dyn Fn(u32) -> [u16; 2]) -> (u32, [u16; 2]) {
    if p.visual & SIZE_MASK != SIZE_AUTO {
        return (p.visual, [NO_MAP_LOOK; 2]);
    }
    if p.nav & NAV_AT_ROAD != 0 {
        let looks = looks_at(p.nav);
        if looks.iter().any(|&l| l != NO_MAP_LOOK) {
            return (p.visual, looks);
        }
    }
    let (size, offset) = auto_size(points, p);
    ((p.visual & !(SIZE_MASK | OFFSET_MASK)) | size | offset, [NO_MAP_LOOK; 2])
}

/// Appends the strokes and polygons of one prefab item. `place` puts a model-space point on the
/// map (x, z); `looks_at` gives the road looks at the control node of a point's navigation flags.
#[allow(clippy::too_many_arguments)]
pub fn build(points: &[MapPoint], item: u32, item_flags: u32, place: &dyn Fn([f32; 3]) -> [f64; 2], looks_at: &dyn Fn(u32) -> [u16; 2], lines: &mut Vec<MapLine>, polys: &mut Vec<MapPoly>, poly_pts: &mut Vec<[f64; 2]>) {
    let mut done = vec![false; points.len()];
    for (i, p) in points.iter().enumerate() {
        if p.nav & 0xFF == 0xFF || done[i] {
            continue;
        }
        if p.visual & SIZE_MASK == SIZE_POLYGON {
            let first = poly_pts.len() as u32;
            let (mut prev, mut cur) = (u32::MAX, i as u32);
            for _ in 0..4 {
                let Some(q) = points.get(cur as usize) else { break };
                done[cur as usize] = true;
                poly_pts.push(place(q.position));
                let next = if q.count > 0 && q.neighbours[0] != prev { q.neighbours[0] } else { q.neighbours[1] };
                (prev, cur) = (cur, next);
            }
            let count = poly_pts.len() as u32 - first;
            if count == 4 {
                polys.push(MapPoly { item, first, count, visual: p.visual });
            } else {
                poly_pts.truncate(first as usize);
            }
            continue;
        }
        let (va, la) = end_of(points, p, looks_at);
        for &j in &p.neighbours[..usize::from(p.count)] {
            if i != 0 && (j as usize) <= i {
                continue;
            }
            let q = &points[j as usize];
            let (vb, lb) = end_of(points, q, looks_at);
            lines.push(MapLine { a: place(p.position), b: place(q.position), item, visual: [va, vb], looks: [la, lb], item_flags });
        }
    }
}

/// The half width of one stroke end from its visual flags (P2, hud-complete.md 4.8 "Prefab
/// map-point width"), in map metres before the zoom's size factor: 9 x the size field's lane
/// factor + the offset field's extra.
pub fn half_width(visual: u32) -> f32 {
    let lanes = match visual & SIZE_MASK {
        0x000 => 0.75,
        0x200 => 2.0,
        0x300 => 3.0,
        0x400 => 4.0,
        0x500 => 2.5,
        0x600 => 3.5,
        0x700 => 4.5,
        0x800 => 1.5,
        _ => 1.0,
    };
    let extra = match visual & OFFSET_MASK {
        0x1000 => 1.0,
        0x2000 => 2.0,
        0x3000 => 5.0,
        0x4000 => 10.0,
        0x5000 => 15.0,
        0x6000 => 20.0,
        0x7000 => 25.0,
        0x9000 => 4.0,
        _ => 0.0,
    };
    9.0 * lanes + extra
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(visual: u32, nav: u32, x: f32, z: f32, nb: &[u32]) -> MapPoint {
        let mut neighbours = [0; 6];
        neighbours[..nb.len()].copy_from_slice(nb);
        MapPoint { visual, nav, position: [x, 0.0, z], neighbours, count: nb.len() as u8 }
    }

    fn run(points: &[MapPoint], looks: [u16; 2]) -> (Vec<MapLine>, Vec<MapPoly>, Vec<[f64; 2]>) {
        let (mut l, mut p, mut q) = (Vec::new(), Vec::new(), Vec::new());
        build(points, 7, 0, &|v| [f64::from(v[0]), f64::from(v[2])], &|_| looks, &mut l, &mut p, &mut q);
        (l, p, q)
    }

    #[test]
    fn p1_each_neighbour_pair_once_point_0_to_all() {
        // 0 - 1 - 2, and 2 lists 0 too: point 0 draws to both, 1 to 2, 2 to nobody higher.
        let pts = [pt(0x200, 1, 0.0, 0.0, &[1, 2]), pt(0x200, 2, 10.0, 0.0, &[0, 2]), pt(0x200, 4, 20.0, 0.0, &[1, 0])];
        let (l, _, _) = run(&pts, [NO_MAP_LOOK; 2]);
        let pairs: Vec<(f64, f64)> = l.iter().map(|s| (s.a[0], s.b[0])).collect();
        assert_eq!(pairs, [(0.0, 10.0), (0.0, 20.0), (10.0, 20.0)]);
    }

    #[test]
    fn p1_point_with_nav_low_byte_ff_is_not_drawn() {
        let pts = [pt(0x200, 0xFF, 0.0, 0.0, &[1]), pt(0x200, 0xFF, 10.0, 0.0, &[0])];
        assert!(run(&pts, [NO_MAP_LOOK; 2]).0.is_empty());
    }

    #[test]
    fn p3_polygon_walks_four_corners_and_marks_them() {
        // Square 0-1-2-3 with neighbours in both orders; corner 2 lists its way back first.
        let pts = [
            pt(SIZE_POLYGON | 1 << 17, 1, 0.0, 0.0, &[1, 3]),
            pt(SIZE_POLYGON, 1, 10.0, 0.0, &[0, 2]),
            pt(SIZE_POLYGON, 1, 10.0, 10.0, &[1, 3]),
            pt(SIZE_POLYGON, 1, 0.0, 10.0, &[2, 0]),
        ];
        let (l, p, q) = run(&pts, [NO_MAP_LOOK; 2]);
        assert!(l.is_empty());
        assert_eq!(p.len(), 1, "the other corners do not start polygons");
        assert_eq!((p[0].count, p[0].visual), (4, SIZE_POLYGON | 1 << 17));
        assert_eq!(q, [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]]);
    }

    #[test]
    fn p2_auto_point_at_a_road_keeps_the_road_looks() {
        let pts = [pt(SIZE_AUTO, NAV_AT_ROAD | 1, 0.0, 0.0, &[1]), pt(0x200, 2, 10.0, 0.0, &[0])];
        let (l, _, _) = run(&pts, [3, NO_MAP_LOOK]);
        assert_eq!(l[0].looks, [[3, NO_MAP_LOOK], [NO_MAP_LOOK; 2]]);
    }

    #[test]
    fn p2_auto_point_without_a_road_takes_one_lane_neighbours() {
        // Neighbours: 2-lane (excluded, has 0x200), 1-lane with offset 0x3000 (taken).
        let pts = [pt(SIZE_AUTO, 1, 0.0, 0.0, &[1, 2]), pt(0x200, 1, 1.0, 0.0, &[0]), pt(0x100 | 0x3000, 1, 2.0, 0.0, &[0])];
        assert_eq!(auto_size(&pts, &pts[0]), (0x100, 0x3000));
        let (l, _, _) = run(&pts, [NO_MAP_LOOK; 2]);
        assert_eq!(l[0].visual[0] & (SIZE_MASK | OFFSET_MASK), 0x3100);
        // No neighbours: 0x100 and offset 0, half width 9.
        let lone = [pt(SIZE_AUTO, 1, 0.0, 0.0, &[])];
        assert_eq!(auto_size(&lone, &lone[0]), (0x100, 0));
        assert_eq!(half_width(0x100), 9.0);
    }

    #[test]
    fn p2_width_table() {
        // hud-complete.md 4.8 examples at S = 0.85: 2.0 gives 15.3, 3.0 22.95, 4.0 30.6, 4.5 34.4 (x 0.85).
        assert_eq!(half_width(0x200) * 0.85, 15.3);
        assert!((half_width(0x300) * 0.85 - 22.95).abs() < 1e-4);
        assert!((half_width(0x400) * 0.85 - 30.6).abs() < 1e-4);
        assert!((half_width(0x700) * 0.85 - 34.425).abs() < 1e-4);
        assert_eq!(half_width(0x000), 6.75);
        assert_eq!(half_width(0x200 | 0x3000), 23.0);
        assert_eq!(half_width(0x800 | 0x9000), 17.5);
    }
}
