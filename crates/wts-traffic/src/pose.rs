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
/// truck headings after a heading-0 teleport: +0.0019, -0.030 (yaw -1.72 deg) and -0.0165 rad).
/// The cab camera offset of every spot (x, z), the same within 0.05 m (spec 27.41); used where a spot has no row of its own.
pub const CAB_OFFSET: [f64; 2] = [-0.40, -1.44];

pub fn spot_pose(spot: [f64; 2]) -> Option<(f64, [f64; 2])> {
    let at = |x: f64, z: f64| (spot[0] - x).abs() < 1.0 && (spot[1] - z).abs() < 1.0;
    if at(-95700.0, 12500.0) {
        Some((0.0019f64.to_degrees(), [-0.40, -1.43]))
    } else if at(-96250.0, 12100.0) {
        Some((-1.72, [-0.38, -1.45]))
    } else if at(-95500.0, 12760.0) {
        Some(((-0.0165f64).to_degrees(), [-0.42, -1.48]))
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
