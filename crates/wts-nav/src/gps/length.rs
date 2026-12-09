//! Stored road length S (spec `gps-complete.md` 2.5): a cubic Bezier from node A to node B with
//! handles along the two node directions. The handle length is refined 4 times, starting at 1.0 m and
//! then one third of the last length. Each pass measures the curve by splitting it at t = 0.5 until
//! (control polyline − chord) < max(tolerance, 1e-5), the tolerance starting at chord / 300 and halving
//! per level, and adds 0.5 × (chord + polyline) per piece. The result is truncated to 0.1 mm.

use crate::build::{P3, add, mul, norm, sub};

/// Deepest split; a piece this deep is taken as it is.
const MAX_LEVEL: u32 = 24;

fn mid(a: P3, b: P3) -> P3 {
    mul(add(a, b), 0.5)
}

fn piece(p: [P3; 4], tol: f64, level: u32) -> f64 {
    let chord = norm(sub(p[3], p[0]));
    let poly = norm(sub(p[1], p[0])) + norm(sub(p[2], p[1])) + norm(sub(p[3], p[2]));
    if poly - chord < tol.max(1e-5) || level >= MAX_LEVEL {
        return 0.5 * (chord + poly);
    }
    // de Casteljau split at t = 0.5.
    let (a, b, c) = (mid(p[0], p[1]), mid(p[1], p[2]), mid(p[2], p[3]));
    let (d, e) = (mid(a, b), mid(b, c));
    let m = mid(d, e);
    piece([p[0], a, d, m], tol * 0.5, level + 1) + piece([m, e, c, p[3]], tol * 0.5, level + 1)
}

/// Length of the Bezier with control points `p` (adaptive, as above, not truncated).
pub fn bezier_length(p: [P3; 4]) -> f64 {
    let chord = norm(sub(p[3], p[0]));
    piece(p, chord / 300.0, 0)
}

/// Control points of the road curve for handle length `h`.
pub fn controls(a: P3, da: P3, b: P3, db: P3, h: f64) -> [P3; 4] {
    [a, add(a, mul(da, h)), sub(b, mul(db, h)), b]
}

/// The refined handle length and the curve length it gives (before truncation).
pub fn refine(a: P3, da: P3, b: P3, db: P3) -> (f64, f64) {
    let mut h = 1.0;
    let mut len = 0.0;
    for _ in 0..4 {
        len = bezier_length(controls(a, da, b, db, h));
        h = len / 3.0;
    }
    // The handle of the last measured curve.
    (len, h)
}

/// Stored road length S: [`refine`], truncated to 0.1 mm.
pub fn road_length(a: P3, da: P3, b: P3, db: P3) -> f64 {
    truncate_01mm(refine(a, da, b, db).0)
}

/// Truncation to 0.1 mm.
pub fn truncate_01mm(v: f64) -> f64 {
    (v * 10_000.0).trunc() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s2_5_road_length_straight_is_chord_truncated() {
        // A straight road along -Z of 39.73046875 m: S truncates to 39.7304.
        let s = road_length([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 0.0, -39.730_468_75], [0.0, 0.0, -1.0]);
        assert_eq!(s, 39.7304);
    }

    #[test]
    fn s2_5_truncate_to_01mm() {
        assert_eq!(truncate_01mm(12.345_67), 12.3456);
        assert_eq!(truncate_01mm(12.345_69), 12.3456);
    }

    #[test]
    fn s2_5_bezier_length_quarter_circle() {
        // A quarter circle of radius 100 by a cubic with the standard 0.5523 handles: length close to
        // 157.08 (the cubic is 0.03 % off a circle).
        let k = 0.552_284_75 * 100.0;
        let len = bezier_length([[0.0, 0.0, 0.0], [k, 0.0, 0.0], [100.0, 0.0, 100.0 - k], [100.0, 0.0, 100.0]]);
        assert!((len - 157.08).abs() < 0.1, "{len}");
    }

    #[test]
    fn s2_5_handle_refined_four_times_from_one_metre() {
        // After refinement the handle is a third of the curve length.
        let (a, b) = ([0.0, 0.0, 0.0], [100.0, 0.0, 100.0]);
        let (len, h) = refine(a, [1.0, 0.0, 0.0], b, [0.0, 0.0, 1.0]);
        assert!((h - len / 3.0).abs() < 1e-9);
        assert!(len > norm(sub(b, a)));
    }
}
