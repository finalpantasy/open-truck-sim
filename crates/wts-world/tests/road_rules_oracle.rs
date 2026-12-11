//! Oracle tables of the settled road rules, run row by row (specs road-node-roll 6 and 7.1, roads-complete R1/R2,
//! road-template-parts 6). Tables are copied unchanged from the oracle proof files.

use glam::{DQuat, DVec3};
use wts_world::road_rules::*;

fn rows(file: &str) -> Vec<Vec<f64>> {
    let text = std::fs::read_to_string(format!("{}/tests/data/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    text.lines().skip(1).map(|l| l.split('\t').map(|c| c.parse::<f64>().unwrap_or(f64::NAN)).collect()).collect()
}

#[test]
fn s3_1_node_euler_matches_oracle() {
    // roads-complete R2.1
    let mut worst = 0.0f64;
    for r in rows("roadroll-euler.tsv") {
        let e = node_euler([r[1] as f32, r[2] as f32, r[3] as f32, r[4] as f32]);
        for k in 0..3 {
            let want = r[5 + k];
            let d = (e[k] - want).abs();
            // yaw is undefined at vertical pitch; compare it only where roll is kept
            if k == 0 && e[1].abs() >= 1.569_051 {
                continue;
            }
            worst = worst.max(d);
            assert!(d < 2e-6, "row {r:?} component {k}: got {} want {want}", e[k]);
        }
    }
    eprintln!("worst euler error {worst:e} rad");
}

#[test]
fn r1_2_r1_3_piece_count_matches_oracle() {
    let mut n = 0;
    for r in rows("roadroll-segcount.tsv") {
        let (len, f70, f34, short_ok, tplr, tpll, rep, want) = (r[0] as f32, r[1] as u32, r[2] as u32, r[3] != 0.0, r[4], r[5], r[6] as u32, r[7] as u32);
        let got = sample_count(len, f70 | f34, short_ok, tplr != 0.0 || tpll != 0.0, rep);
        assert_eq!(got, want, "row {r:?}");
        n += 1;
    }
    assert_eq!(n, 928);
}

#[test]
fn r1_3_copies_float_edge_and_repeat_two() {
    assert_eq!(template_copies(45.0, 1), 4);
    assert_eq!(template_copies(15.0, 1), 1);
    assert_eq!(template_copies(30.0, 1), 2);
    assert_eq!(template_copies(40.0, 2), 1);
    assert_eq!(template_copies(100.0, 2), 3);
    assert_eq!(template_copies(65.6, 1), 5);
    assert_eq!(template_copies(1.0, 2), 1);
}

#[test]
fn r1_1_length_cap() {
    assert!(!too_long(1000.0));
    assert!(too_long(1000.5));
}

fn curve(r: &[f64]) -> RoadCurve {
    let node = |o: usize| {
        let p = DVec3::new(r[o], r[o + 1], r[o + 2]) / 256.0;
        let q = [r[o + 3] as f32, r[o + 4] as f32, r[o + 5] as f32, r[o + 6] as f32];
        let [w, x, y, z] = q.map(f64::from);
        let fwd = DVec3::new(-2.0 * (x * z + w * y), 2.0 * (w * x - y * z), -(1.0 - 2.0 * (x * x + y * y)));
        (p, fwd, node_euler(q)[2])
    };
    let (p0, f0, r0) = node(6);
    let (p1, f1, r1) = node(13);
    RoadCurve::new(p0, f0, r0, p1, f1, r1, r[5])
}

fn modulo(v: f64) -> f64 {
    v.rem_euclid(512.0)
}

#[test]
fn s6_frame_position_and_heading_match_oracle() {
    // roads-complete R2.2, R2.4
    let mut worst = 0.0f64;
    let mut count = 0;
    for r in rows("roadroll-frame.tsv") {
        let (t, d, h, flip) = (r[1], r[2], r[3], r[4] != 0.0);
        let c = curve(&r);
        let p = c.place(t, d, h);
        // fix-batch ocv-rf: the oracle works in single precision on the world coordinate; 20 mm from 1 km up, 1 mm below
        // (spec 6 states the 18 mm bound)
        let big = [r[6], r[7], r[8], r[13], r[14], r[15]].iter().fold(0.0f64, |m, v| m.max(v.abs() / 256.0));
        let tol = if big < 1_000.0 { 0.001 } else { 0.02 };
        let want = [r[20], r[21], r[22]];
        for (k, got) in [p.x, p.y, p.z].into_iter().enumerate() {
            // the oracle returns each axis modulo 512 m of the world position
            let diff = (modulo(got) - modulo(want[k])).abs();
            let diff = diff.min(512.0 - diff);
            worst = worst.max(diff);
            assert!(diff < tol, "row {r:?} axis {k}: got {got} want {}", want[k]);
        }
        let q = c.object_turn(t, d, flip);
        let want_q = DQuat::from_xyzw(r[25], r[26], r[27], r[24]);
        let dot = q.dot(want_q).abs();
        // heading is undefined for a zero-length tangent; every oracle row has a tangent
        assert!(dot > 0.999, "row {r:?}: turn {q:?} want {want_q:?}");
        count += 1;
    }
    eprintln!("{count} frame rows, worst position error {worst} m");
}

#[test]
fn s6_objects_get_heading_only_and_reverse_at_nonpositive_offset() {
    let c = RoadCurve::new(DVec3::ZERO, DVec3::NEG_Z, 0.0, DVec3::new(0.0, 5.0, -100.0), DVec3::new(0.0, 0.1, -1.0).normalize(), 0.2, 100.0);
    for t in [-0.1, 0.0, 0.5, 1.0, 1.1] {
        for d in [-7.0, 0.0, 3.5] {
            let q = c.object_turn(t, d, false);
            let up = q * DVec3::Y;
            assert!((up - DVec3::Y).length() < 1e-12, "no pitch or roll");
            let fwd = q * DVec3::NEG_Z;
            assert_eq!(fwd.z < 0.0, d > 0.0, "t {t} d {d} fwd {fwd:?}");
        }
    }
    assert!((c.object_turn(0.5, 3.5, true) * DVec3::NEG_Z).z > 0.0);
}

#[test]
fn s6_t_is_not_clamped_and_positive_roll_raises_plus_x() {
    // roads-complete R2.3
    let c = RoadCurve::new(DVec3::ZERO, DVec3::NEG_Z, 0.0, DVec3::new(0.0, 0.0, -100.0), DVec3::NEG_Z, 12f64.to_radians(), 100.0);
    assert!(c.place(1.1, 0.0, 0.0).z < -100.0);
    assert!(c.place(-0.1, 0.0, 0.0).z > 0.0);
    let hi = c.place(1.0, 10.0, 0.0);
    assert!((hi.x - 9.781).abs() < 1e-3 && (hi.y - 2.079).abs() < 1e-3, "{hi:?}");
    let lo = c.place(1.0, -10.0, 0.0);
    assert!((lo.y + 2.079).abs() < 1e-3);
    let mid = c.place(0.5, 10.0, 1.0);
    assert!((mid.y - 2.045).abs() < 1e-3 && (mid.x - 9.945).abs() < 1e-3, "{mid:?}");
}

#[test]
fn r5_centre_strip_only_with_positive_road_offset() {
    assert!(!builds_centre_strip(0.0));
    assert!(!builds_centre_strip(-1.0));
    assert!(builds_centre_strip(2.0));
    assert!(builds_centre_strip(0.01));
}

#[test]
fn s6_lane_offsets_match_oracle() {
    let mut n = 0;
    for r in rows("roadlook-laneoffs.tsv") {
        let (ro, nl) = (r[0] as f32, r[1] as usize);
        let offs: Vec<f32> = r[3..3 + nl].iter().map(|v| *v as f32).collect();
        let got = lane_check(ro, &offs);
        assert_eq!(got.ok, r[9] != 0.0, "row {r:?}");
        let warns: Vec<usize> = [11usize, 13, 15].iter().filter(|&&i| !r[i].is_nan()).map(|&i| r[i] as usize).collect();
        assert_eq!(got.warned, warns, "row {r:?}");
        if !got.ok {
            assert_eq!(got.rejected.map(|i| i + 1), Some(r[17] as usize), "row {r:?}");
        }
        n += 1;
    }
    assert_eq!(n, 576);
}

#[test]
fn s6_lane_check_right_side_hand_built() {
    // the walk is the same for either side; right side lists are checked after the left
    assert_eq!(lane_check(2.25, &[0.0, 0.0]), LaneCheck { ok: true, rejected: None, warned: vec![] });
    assert_eq!(lane_check(0.0, &[0.0, -2.25]), LaneCheck { ok: true, rejected: None, warned: vec![] });
    assert_eq!(lane_check(2.25, &[2.25, -4.5]), LaneCheck { ok: true, rejected: None, warned: vec![1] });
    assert_eq!(lane_check(0.0, &[-2.25, 0.0]), LaneCheck { ok: false, rejected: Some(0), warned: vec![] });
    assert_eq!(lane_check(0.0, &[]), LaneCheck { ok: true, rejected: None, warned: vec![] });
}

#[test]
#[ignore = "open O4 / RL-2: overlay scheme weight and |n; draw no overlay part until the stock pattern is known"]
fn open_o4_overlay_parts() {}

#[test]
#[ignore = "open O-RL1 / RL-1: legacy road surface and its lines; current legacy_road.rs surface stays"]
fn open_o_rl1_legacy_surface() {}

#[test]
#[ignore = "open O6 / RD-1: collision follows the roll on roads"]
fn open_o6_collision_follows_roll() {}

#[test]
fn r2_5_sample_parameter_is_index_over_count_last_exactly_one() {
    // roads-complete R2.5
    assert_eq!(sample_t(0, 4), 0.0);
    assert_eq!(sample_t(1, 4), 0.25);
    assert_eq!(sample_t(3, 3), 1.0);
    let n = 7;
    assert_eq!(sample_t(n, n), 1.0);
    assert!((0..n).all(|i| sample_t(i, n) < sample_t(i + 1, n)));
}

#[test]
fn r2_6_no_cap_on_the_roll() {
    // roads-complete R2.6: a 37.8 degree roll (the census maximum) is used as given, a 90 degree one too.
    for deg in [37.8f64, 90.0, 200.0] {
        let c = RoadCurve::new(DVec3::ZERO, DVec3::NEG_Z, deg.to_radians(), DVec3::new(0.0, 0.0, -100.0), DVec3::NEG_Z, deg.to_radians(), 100.0);
        assert!((c.roll(0.3) - deg.to_radians()).abs() < 1e-12);
        let p = c.place(0.5, 10.0, 0.0);
        assert!((p.x - 10.0 * deg.to_radians().cos()).abs() < 1e-9 && (p.y - 10.0 * deg.to_radians().sin()).abs() < 1e-9, "{deg}: {p:?}");
    }
}

#[test]
fn r4_8d_edge_variant_follows_flag_bit_24() {
    // roads-complete R4.8d
    assert_eq!(edge_variant_key(1 << 24), "variant_5");
    assert_eq!(edge_variant_key(0), "variant_15");
    assert_eq!(edge_variant_key(!(1u32 << 24)), "variant_15");
    assert_eq!(edge_variant_key(u32::MAX), "variant_5");
}

#[test]
fn r1_6_handover_test_per_side() {
    use wts_world::road_rules::{side_takes_handover as h, FLAG_PER_5M};
    // Example of R1.6: item A look x, item B look y with 5 copies takes a hand-over; with 1 copy (S = 1) it does not.
    assert!(h(true, true, true, 1, 2, 0, 5));
    assert!(!h(true, true, true, 1, 2, 0, 1));
    // Per-5 m mode: n = 3, so S must exceed 3.
    assert!(!h(true, true, true, 1, 2, FLAG_PER_5M, 3));
    assert!(h(true, true, true, 1, 2, FLAG_PER_5M, 6));
    // Every other condition off: same look, no template, neighbour not a road, neighbour builds no geometry.
    assert!(!h(true, true, true, 2, 2, 0, 5));
    assert!(!h(true, false, true, 1, 2, 0, 5));
    assert!(!h(false, true, true, 1, 2, 0, 5));
    assert!(!h(true, true, false, 1, 2, 0, 5));
}
