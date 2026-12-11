//! Curve item math of spec `item-collision-and-curves.md` section 13 (settled rules only): the Bezier point,
//! the step-rule length, the fixed-step closest-t bisection, the plane curvature, the stored item length and its
//! limits. All in f32 like the game; oracle tables in `tests/data/curves-*.tsv`.
//!
//! Open (13.6): the runtime trigger that recomputes the item length at build time; the stored length is what the
//! recompute gives on stock data, so [`item_length`] uses the stored value for non-straight items.
//! Open (13.1 O2): the part picker only has its generator settled (standard MT19937 seeded with the sub-curve's
//! `random_seed`); how draws pick parts is not in the spec, so no picker is built here.

pub type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mid(a: V3, b: V3) -> V3 {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, (a[2] + b[2]) * 0.5]
}
fn len(a: V3) -> f32 {
    ((a[1] * a[1] + a[0] * a[0]) + a[2] * a[2]).sqrt()
}
fn dist2(a: V3, b: V3) -> f32 {
    let d = sub(a, b);
    (d[0] * d[0] + d[1] * d[1]) + d[2] * d[2]
}

/// 13.5 O3: cubic Bernstein point at `t`; `t` is not clamped (extrapolates).
pub fn bezier_point(p: [V3; 4], t: f32) -> V3 {
    let u = 1.0 - t;
    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    let mut o = [0.0f32; 3];
    for (k, o) in o.iter_mut().enumerate() {
        *o = w[0] * p[0][k] + w[1] * p[1][k] + w[2] * p[2][k] + w[3] * p[3][k];
    }
    o
}

/// 13.5 O5: signed plane curvature in x-z; 0 when the denominator is below 1e-5.
pub fn bezier_curvature(p: [V3; 4], t: f32) -> f32 {
    let u = 1.0 - t;
    let d1 = [-3.0 * u * u, 3.0 * u * u - 6.0 * u * t, 6.0 * u * t - 3.0 * t * t, 3.0 * t * t];
    let d2 = [6.0 * u, -12.0 * u + 6.0 * t, 6.0 * u - 12.0 * t, 6.0 * t];
    let f = |c: [f32; 4], k: usize| c[0] * p[0][k] + c[1] * p[1][k] + c[2] * p[2][k] + c[3] * p[3][k];
    let (x1, z1, x2, z2) = (f(d1, 0), f(d1, 2), f(d2, 0), f(d2, 2));
    let s = x1 * x1 + z1 * z1;
    let den = s * s.sqrt();
    if den < 1e-5 {
        return 0.0;
    }
    (x1 * z2 - z1 * x2) / den
}

/// 13.5 O4: fixed-step bisection on t in [0, 1], exactly `steps` steps, no early stop (0 steps give 0.5).
/// Each step compares the squared distances at the interval ends: lo strictly nearer -> hi = m, else (a tie too) lo = m.
/// The result is (lo + hi) / 2. Matches the oracle within 1e-3 (f32 bisector ties).
pub fn closest_t(p: [V3; 4], q: V3, steps: u32) -> f32 {
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..steps {
        let m = (lo + hi) * 0.5;
        if dist2(bezier_point(p, lo), q) < dist2(bezier_point(p, hi), q) {
            hi = m;
        } else {
            lo = m;
        }
    }
    (lo + hi) * 0.5
}

const MAX_SPLIT: u32 = 60;

fn piece(p: [V3; 4], leg1: f32, leg3: f32, tol: f32, level: u32) -> f32 {
    let chord = len(sub(p[3], p[0]));
    let poly = (len(sub(p[2], p[1])) + leg1) + leg3;
    if tol.max(1e-5) <= poly - chord && level < MAX_SPLIT {
        let (a, b, c) = (mid(p[0], p[1]), mid(p[1], p[2]), mid(p[2], p[3]));
        let (d, e) = (mid(a, b), mid(b, c));
        let m = mid(d, e);
        // 13.2.3 (Correction 12-10): outer legs halve; the inner leg of both halves is |R1 - L2| / 2; right half reversed.
        let h = len(sub(e, d)) * 0.5;
        let t = tol * 0.5;
        return piece([p[0], a, d, m], leg1 * 0.5, h, t, level + 1) + piece([p[3], c, e, m], leg3 * 0.5, h, t, level + 1);
    }
    (chord + poly) * 0.5
}

/// 13.1 O1 / 13.2.3 (Correction 12-10): one pass; legs are given by the caller, never re-measured at the top level.
pub fn bezier_pass_legs(p: [V3; 4], leg1: f32, leg3: f32, tol: f32) -> f32 {
    piece(p, leg1, leg3, tol, 0)
}

/// The pass with the legs measured from the points.
pub fn bezier_pass(p: [V3; 4], tol: f32) -> f32 {
    bezier_pass_legs(p, len(sub(p[1], p[0])), len(sub(p[3], p[2])), tol)
}

/// One pass with legs read from the points and tol = chord x 0.0033333334.
pub fn bezier_pass_auto(p: [V3; 4]) -> f32 {
    let chord = len(sub(p[3], p[0]));
    bezier_pass(p, chord * 0.0033333334)
}

/// Length of the curve from node A to node B: D is B - A, `t0`/`t1` the node tangents (not normalized); s = 3,
/// then 4 passes, each pass value being the next s (13.5, gps-complete 14.2 rule).
pub fn bezier_length(d: V3, t0: V3, t1: V3) -> f32 {
    let k = 0.33333334f32;
    let mut s = 3.0f32;
    for _ in 0..4 {
        let p1 = [t0[0] * s * k, t0[1] * s * k, t0[2] * s * k];
        let p2 = [d[0] - t1[0] * s * k, d[1] - t1[1] * s * k, d[2] - t1[2] * s * k];
        s = bezier_pass_auto([[0.0; 3], p1, p2, d]);
    }
    s
}

/// 13.5 O6: distance of two nodes in map units (1/256 m), result in 1/256 m rounded down to 1/16 m.
pub fn whole_unit_distance(a: [i32; 3], b: [i32; 3]) -> i32 {
    let mut sum: i64 = 0;
    for k in 0..3 {
        let d = (a[k] as i64) - (b[k] as i64);
        sum += d * d / 256;
    }
    (isqrt(sum as u64) * 16) as i32
}

fn isqrt(n: u64) -> u64 {
    let mut r = (n as f64).sqrt() as u64;
    while r * r > n {
        r -= 1;
    }
    while (r + 1) * (r + 1) <= n {
        r += 1;
    }
    r
}

/// Header flag bit 21: "straight" item; its length is the whole-unit node distance.
pub const STRAIGHT: u32 = 0x20_0000;

/// 13.5: the item length the build uses (meters). Straight-flag items: the whole-unit node distance (1/16 m
/// floor); others: the stored length (equal to the Bezier rule on stock data; trigger open, 13.6).
pub fn item_length(header_flags: u32, stored: f32, node_a: [i32; 3], node_b: [i32; 3]) -> f32 {
    if header_flags & STRAIGHT != 0 {
        whole_unit_distance(node_a, node_b) as f32 / 256.0
    } else {
        stored
    }
}

/// 13.5.2: a length under 0.5 m or over 1000 m builds nothing.
pub fn draws(length: f32) -> bool {
    (0.5..=1000.0).contains(&length)
}

/// 13.5.2: a length under 1.0 m clears every sub-curve's generated piece list.
pub fn clears_pieces(length: f32) -> bool {
    length < 1.0
}

/// roads-complete R2.2 and R7.6: the curve's control offsets are `forward x L x factor`; the factor is 0.33333334,
/// or 1.0 when item flag bit 21 ("linear path") is set. [code]
pub fn tangent_factor(header_flags: u32) -> f32 {
    if header_flags & STRAIGHT != 0 { 1.0 } else { 0.33333334 }
}

/// roads-complete R7.1: the start part is drawn when `first_part` is named and the item is not joined to the
/// backward item; the end part likewise with `last_part` and the forward item. [code]
pub fn end_part_drawn(part_named: bool, joined: bool) -> bool {
    part_named && !joined
}

/// roads-complete R7.5: sub-curve flag bit 0 mirrors the layout: side factor -1.0, else +1.0 (winding swap and
/// reflected normals follow the sign; collision pieces take the same factor). [code]
pub fn side_factor(sub_flags: u32) -> f32 {
    if sub_flags & 1 != 0 { -1.0 } else { 1.0 }
}

/// roads-complete R7.6: sub-curve flag bit 2 ("perlin noise") switches a material batch on, except for materials
/// that carry their own flag bit 12; bits 1 and 3 are not read by the game build. [code]
pub fn perlin_noise_on(sub_flags: u32, material_flags: u32) -> bool {
    sub_flags & 4 != 0 && material_flags & (1 << 12) == 0
}

/// roads-complete R7.3: scale is uniform on x, y and z; `height_offsets`, `start_offset` and `end_offset` are not
/// scaled, and there is no terrain clamp. [code]
pub fn scale_vertex(v: V3, scale: f32) -> V3 {
    [v[0] * scale, v[1] * scale, v[2] * scale]
}

#[cfg(test)]
mod r7_tests {
    use super::*;

    #[test]
    fn r2_2_tangent_factor() {
        assert_eq!(tangent_factor(0), 0.33333334);
        assert_eq!(tangent_factor(STRAIGHT), 1.0);
        assert_eq!(tangent_factor(!STRAIGHT), 0.33333334);
    }

    #[test]
    fn r7_ends_side_bits() {
        assert!(end_part_drawn(true, false));
        assert!(!end_part_drawn(true, true));
        assert!(!end_part_drawn(false, false));
        assert_eq!((side_factor(1), side_factor(0), side_factor(0b1010)), (-1.0, 1.0, 1.0));
        assert!(perlin_noise_on(4, 0));
        assert!(!perlin_noise_on(4, 1 << 12));
        assert!(!perlin_noise_on(0b1010, 0));
    }

    #[test]
    fn r7_3_scale_is_uniform() {
        assert_eq!(scale_vertex([1.0, -2.0, 4.0], 1.5), [1.5, -3.0, 6.0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(name: &str) -> Vec<Vec<f64>> {
        let path = format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).unwrap();
        text.lines().skip(1).filter(|l| !l.is_empty()).map(|l| {
            l.split('\t').map(|c| {
                if let Some(h) = c.strip_prefix("0x") { u64::from_str_radix(h, 16).unwrap() as f64 } else { c.parse().unwrap() }
            }).collect()
        }).collect()
    }
    fn v(r: &[f64], i: usize) -> V3 { [r[i] as f32, r[i + 1] as f32, r[i + 2] as f32] }
    /// Curve of the point/closest/curv tables: P0 origin, P1 = d0, P2 = P3 - d3.
    fn curve(r: &[f64]) -> [V3; 4] {
        let (d0, p3, d3) = (v(r, 0), v(r, 3), v(r, 6));
        [[0.0; 3], d0, sub(p3, d3), p3]
    }
    fn near(a: f32, b: f32, rel: f32, abs: f32) -> bool { (a - b).abs() <= abs + rel * b.abs() }

    #[test]
    fn s13_1_bezier_length_pass_rows() {
        let mut bad = 0;
        for f in ["curves-bezlen.tsv", "curves-bezlen-real.tsv"] {
            for r in rows(f) {
                let p = [v(&r, 0), v(&r, 3), v(&r, 6), v(&r, 9)];
                let got = bezier_pass_legs(p, r[12] as f32, r[13] as f32, r[14] as f32);
                if !near(got, r[15] as f32, 1e-5, 1e-5) { bad += 1; eprintln!("{f} {r:?} got {got}"); }
            }
        }
        assert_eq!(bad, 0);
    }

    #[test]
    fn s13_2_cusp_returns_step_rule_not_arc_length() {
        let p = [[0.0; 3], [13.333333, 0.0, 0.0], [-3.333333, 0.0, 0.0], [10.0, 0.0, 0.0]];
        assert!((bezier_pass_auto(p) - 12.222223).abs() < 1e-4);
    }

    #[test]
    fn s13_2_tolerance_zero_clamps_and_degenerate() {
        let st = [[0.0; 3], [0.0, 0.0, 1.0 / 3.0], [0.0, 0.0, 2.0 / 3.0], [0.0, 0.0, 1.0]];
        assert!((bezier_pass(st, 0.0) - 1.0).abs() < 1e-6);
        assert_eq!(bezier_pass([[0.0; 3]; 4], 0.0), 0.0);
    }

    #[test]
    fn s13_5_o3_point_rows_unclamped_t() {
        for f in ["curves-bezpt.tsv", "curves-bezpt-real.tsv"] {
            for r in rows(f) {
                let got = bezier_point(curve(&r), r[9] as f32);
                for k in 0..3 { assert!((got[k] - r[15 + k] as f32).abs() < 1e-5, "{f} {r:?} {got:?}"); }
            }
        }
    }

    #[test]
    fn s13_5_o4_closest_t_rows() {
        let mut bad = 0;
        let mut n = 0;
        for f in ["curves-closest.tsv", "curves-closest-real.tsv"] {
            for r in rows(f) {
                n += 1;
                let got = closest_t(curve(&r), v(&r, 10), r[13] as u32);
                if (got - r[15] as f32).abs() > 1e-3 { bad += 1; if bad < 5 { eprintln!("{f} {r:?} got {got}"); } }
            }
        }
        assert_eq!((bad, n), (0, 816));
    }

    #[test]
    fn s13_5_o4_zero_steps() {
        let c = [[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]];
        assert_eq!(closest_t(c, [9.0, 0.0, 0.0], 0), 0.5);
    }

    #[test]
    fn s13_5_o5_curvature_rows_and_zero_denominator() {
        for f in ["curves-curv.tsv", "curves-curv-real.tsv"] {
            for r in rows(f) {
                let got = bezier_curvature(curve(&r), r[9] as f32);
                assert!(near(got, r[15] as f32, 1e-3, 1e-6), "{f} {r:?} got {got}");
            }
        }
        assert_eq!(bezier_curvature([[1.0, 0.0, 1.0]; 4], 0.5), 0.0);
    }

    #[test]
    fn s13_5_o6_whole_unit_distance_rows() {
        for f in ["curves-intdist.tsv", "curves-intdist-real.tsv"] {
            for r in rows(f) {
                let a = [r[0] as i32, r[1] as i32, r[2] as i32];
                let b = [r[3] as i32, r[4] as i32, r[5] as i32];
                assert_eq!(whole_unit_distance(a, b), r[6] as i32, "{f} {r:?}");
            }
        }
        assert_eq!(whole_unit_distance([0; 3], [256, 0, 0]), 256);
        assert_eq!(whole_unit_distance([0; 3], [1, 0, 0]), 0);
    }

    #[test]
    fn s13_5_item_length_flag_and_limits() {
        let a = [-24545310, 6883, 3365739];
        let b = [-24557921, 6883, 3362447];
        assert_eq!(item_length(STRAIGHT, 1.0, a, b), 50.875);
        assert_eq!(item_length(0, 49.438297, a, b), 49.438297);
        assert!(!draws(0.49) && draws(0.5) && draws(1000.0) && !draws(1000.5));
        assert!(clears_pieces(0.99) && !clears_pieces(1.0));
    }

    #[test]
    fn s13_5_bezier_length_straight_is_chord() {
        let d = [0.0, 0.0, -50.0];
        let l = bezier_length(d, [0.0, 0.0, -1.0], [0.0, 0.0, -1.0]);
        assert!((l - 50.0).abs() < 1e-4);
    }
}
