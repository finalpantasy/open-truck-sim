//! Worked examples of `gps-complete.md` 3.4, 10, 11.2-11.4, 16.6 and 17.2 as unit tests over the shown-pair and nav-node code.

use super::ppdnav::{Connection, NavNode, length};
use super::shown::{Arm, Entry, NO_PROVIDER_SPEED, PanelUnit, fill_suffix, minutes, panel_distance, shown, strip_distance};

fn entry(own: [f64; 2], tc: f64) -> Entry {
    Entry { own, tc, ..Entry::default() }
}

#[test]
fn s3_4_trailer_in_the_yard_start_and_target_are_one_node_so_the_pair_is_arm_a_only() {
    // gps-complete 3.4, 10, 11, 11.3, 17.2 (trailer in the source yard, G4 a_pickup): 85.40 m from node ...35AC, tc 3.
    let mut v = vec![entry([0.0, 0.0], 3.0)];
    fill_suffix(&mut v);
    let p = shown(&v, Arm::A { next: 0, d: 85.40 }, false);
    assert!((p[0] - 256.2).abs() < 1e-9, "{p:?}");
    // 256.2 / 17.2 = 14.9 s (measured 256.21 m and 14.9 s).
    assert!((p[1] - 256.2 / NO_PROVIDER_SPEED).abs() < 1e-9 && (p[1] - 14.9).abs() < 0.01, "{p:?}");
    // Panel "279 yd / 0 min", strip "0 min; 0 mi".
    assert_eq!(panel_distance(256.21, true), (279, PanelUnit::Yards));
    assert_eq!((strip_distance(p[0], true), minutes(p[1])), (0, 0));
}

#[test]
fn s11_4_short_checkpoint_leg_is_4_mi_and_9_min() {
    // gps-complete 11, 11.4: D 3,252.5 m / 333.3 s plus the offset 169.16 m x 20 = 3,383.1 m, 196.7 s.
    let mut v = vec![entry([0.0, 0.0], 20.0), entry([3252.5, 333.3], 20.0)];
    fill_suffix(&mut v);
    let p = shown(&v, Arm::A { next: 0, d: 169.16 }, false);
    assert!((p[0] - 6635.7).abs() < 0.2 && (p[1] - (333.3 + 3383.2 / NO_PROVIDER_SPEED)).abs() < 0.01, "{p:?}");
    // Shown 6,635.6 m = 4.12 mi -> 4 mi; 530.0 s -> 9 min.
    assert_eq!(strip_distance(6635.6, true), 4);
    assert_eq!(minutes(530.0), 9);
}

#[test]
fn s11_2_prefab_entry_distance_is_tc_times_the_nav_node_table_length() {
    // gps-complete 11, 11.2: the table lengths, not the nav-curve lengths, times tc.
    let node = |to, len| NavNode { kind: 0, index: 0, connections: vec![Connection { to, length: len, curves: vec![0] }] };
    let us138 = vec![node(2, 5.5), node(0, 0.0), node(1, 24.5)];
    // us_138 0 -> 2 is 5.5 (tc 3: 16.50); node 2 -> 1 is 24.5 (73.50).
    assert_eq!(length(&us138, 0, 2), Some(5.5));
    assert!((3.0 * length(&us138, 0, 2).unwrap() - 16.5).abs() < 1e-6);
    assert!((3.0 * length(&us138, 2, 1).unwrap() - 73.5).abs() < 1e-6);
    let p2o0d2 = vec![node(2, 5.0)];
    assert!((3.0 * length(&p2o0d2, 0, 2).unwrap() - 15.0).abs() < 1e-6);
    // 2o056 0 -> 3 is 9.4801 (not the curve length 24.94 or 29.458).
    let p2o056 = vec![node(3, 9.4801)];
    assert_eq!(length(&p2o056, 0, 3), Some(9.4801));
    assert_eq!(length(&p2o056, 0, 2), None);
}

#[test]
fn s16_6_strip_rounding_is_half_up_and_negative_counts_as_zero() {
    // gps-complete 16.6 (snapui 132 of 132): floor(m x 0.001 + 0.5) km, floor(s / 60 + 0.5) min.
    assert_eq!((strip_distance(500.0, false), strip_distance(499.0, false)), (1, 0));
    assert_eq!((minutes(30.0), minutes(29.0), minutes(3570.0)), (1, 0, 60));
    assert_eq!((strip_distance(-1000.0, false), strip_distance(-1000.0, true), minutes(-90.0)), (0, 0, 0));
}
