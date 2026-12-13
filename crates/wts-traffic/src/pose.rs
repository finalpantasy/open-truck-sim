//! The standing player's pose in the headless runs: stock's heading convention and the cab camera (spec 27.41).

/// Forward on the ground (x, z) of a stock heading in degrees: heading 0 looks along -z and a positive heading turns toward -x,
/// so forward = (-sin h, -cos h) (spec 27.41 addendum; stock reports the heading in radians).
pub fn forward_of(heading_deg: f64) -> [f32; 2] {
    let h = heading_deg.to_radians();
    [(-h.sin()) as f32, (-h.cos()) as f32]
}

/// World offset (x, z) of a point given in the truck frame at heading 0 (x east, z south), turned with the truck's heading.
/// The cab camera sits at (-0.4, -1.44) there: 0.4 m west and 1.44 m ahead of the truck origin (spec 27.41 measured offsets).
pub fn turned_offset(heading_deg: f64, offset: [f64; 2]) -> [f64; 2] {
    let h = heading_deg.to_radians();
    [offset[0] * h.cos() + offset[1] * h.sin(), -offset[0] * h.sin() + offset[1] * h.cos()]
}

/// The camera pose of a spot: its heading in degrees and its (x, z) offset from the truck origin at heading 0.
/// Measured in stock (spec 27.41 and its addendum, camera zone origin minus truck zone origin; headings are the settled
/// truck headings after a heading-0 teleport). The settled heading differs by session (spot a: -0.0007 and +0.0019 rad in two
/// teleports of one session, 27.52); spots a and c and the ring spot use the 27.52 session (a: -0.0007, the pose whose point
/// list holds the east point that feeds the 3,837 m chain, as the reference sessions' inflow shows), spot 2 the 27.41 read.
/// The cab camera offset of every spot (x, z), the same within 0.05 m (spec 27.41); used where a spot has no row of its own.
pub const CAB_OFFSET: [f64; 2] = [-0.40, -1.44];

pub fn spot_pose(spot: [f64; 2]) -> Option<(f64, [f64; 2])> {
    spot_row(spot).map(|r| (r.0.to_degrees(), r.1))
}

/// The stored orientations (w, x, y, z) of the camera and truck zone owners at a spot (27.52, `memwatch zones`), for the gather
/// volume (2.2). Spot 2 has the camera's (27.41) and a level truck at its heading.
pub fn spot_tilt(spot: [f64; 2]) -> Option<([f32; 4], [f32; 4])> {
    spot_row(spot).map(|r| (r.2, r.3))
}

/// Where stock's truck origin settles after the teleport to a spot (x, z offset; 27.41 and 27.52, truck zone origin minus the
/// spot). A front-list item can sit within 0.3 m of the volume edge (27.52: item 190049 at spot a).
pub fn spot_settle(spot: [f64; 2]) -> [f64; 2] {
    spot_row(spot).map_or([0.0; 2], |r| r.4)
}

/// (heading rad, camera offset at heading 0, camera quaternion, truck quaternion, truck settle offset).
#[allow(clippy::type_complexity)]
fn spot_row(spot: [f64; 2]) -> Option<(f64, [f64; 2], [f32; 4], [f32; 4], [f64; 2])> {
    let at = |x: f64, z: f64| (spot[0] - x).abs() < 1.0 && (spot[1] - z).abs() < 1.0;
    if at(-95700.0, 12500.0) {
        Some((-0.0007, [-0.405, -1.434], [0.999_655, -0.026_268, -0.000_344, 0.000_086], [1.0, -0.000_182, -0.000_341, 0.000_191], [-0.001, 0.329]))
    } else if at(-96250.0, 12100.0) {
        Some(((-1.72f64).to_radians(), [-0.38, -1.45], [0.999_53, -0.026_56, -0.015_02, 0.000_74], [0.999_887_5, 0.0, -0.014_999_4, 0.0], [-0.13, 0.20]))
    } else if at(-95500.0, 12760.0) {
        Some((-0.0134, [-0.426, -1.476], [0.999_509, -0.030_301, -0.006_796, 0.004_164], [0.999_906, -0.008_251, -0.006_631, 0.008_679], [-0.087, 0.201]))
    } else if at(-95820.0, 12720.0) {
        Some((-0.0006, [-0.403, -1.434], [0.999_655, -0.026_251, -0.000_305, -0.000_138], [1.0, -0.000_147, -0.000_308, -0.000_261], [-0.002, 0.284]))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows (spec 27.41): stock forward = (-sin h, -cos h). Heading -1.72 deg (spot 2) points a little east of -z (+x), +0.11 deg
    /// (spot a) a little west; +90 deg looks west (-x); 180 looks along +z. The old CLI used (sin h, -cos h) and mirrored all of these.
    #[test]
    fn heading_uses_stocks_sign() {
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
        assert!(near(forward_of(0.0), [0.0, -1.0]));
        assert!(near(forward_of(90.0), [-1.0, 0.0]), "+90 deg looks west");
        assert!(near(forward_of(180.0), [0.0, 1.0]));
        assert!(forward_of(-1.72)[0] > 0.0, "spot 2 yaw -1.72 deg: toward +x");
        assert!(forward_of(0.0019f64.to_degrees())[0] < 0.0, "spot a +0.0019 rad: toward -x");
        assert!((forward_of((-0.0165f64).to_degrees())[0] - 0.0165).abs() < 1e-4, "spot c: sin(0.0165)");
    }

    /// Rows (spec 27.41): spot a camera minus truck (-0.40, -1.43) in x and z; at the settled heading the offset turns by under 2 deg,
    /// so it stays within 0.05 m of the measured one; at +90 deg (west) the 1.44 m ahead becomes 1.44 m toward -x.
    #[test]
    fn the_cab_camera_offset_turns_with_the_truck() {
        let (h, off) = spot_pose([-96250.0, 12100.0]).unwrap();
        let w = turned_offset(h, off);
        assert!((w[0] + 0.38).abs() < 0.06 && (w[1] + 1.45).abs() < 0.02, "spot 2: {w:?}");
        let w = turned_offset(90.0, [0.0, -1.44]);
        assert!((w[0] + 1.44).abs() < 1e-9 && w[1].abs() < 1e-9, "ahead of a west-facing truck is west: {w:?}");
        assert!(spot_pose([0.0, 0.0]).is_none());
    }
}
