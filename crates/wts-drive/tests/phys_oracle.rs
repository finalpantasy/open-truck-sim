//! Oracle proof tables for the spring working point, damper coefficient and the aerodynamic
//! drag (spec truck-physics-complete 6.2, 6.3 and 8.1), every row. Column meanings: spec 6.2 proof note.

use wts_drive::data::SuspensionClass;
use wts_drive::phys_rules::*;

fn rows(text: &str) -> (Vec<&str>, Vec<Vec<f64>>) {
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().unwrap().trim_end().split('\t').collect();
    let body = lines.filter(|l| !l.trim().is_empty()).map(|l| l.trim_end().split('\t').map(|v| v.parse().unwrap()).collect()).collect();
    (head, body)
}

fn col(head: &[&str], name: &str) -> usize {
    head.iter().position(|h| *h == name).unwrap_or_else(|| panic!("column {name}"))
}

/// The `cls` column is a class name token; token 0 is "anything else". Each id is mapped by the
/// damper shape pair it carries in the same rows (`rreb`, `shi`), which the test also checks.
fn class_of(id: u64) -> SuspensionClass {
    match id {
        0 => SuspensionClass::Heavy,
        1_687_026_487_773 => SuspensionClass::Standard,
        64_127_613 => SuspensionClass::Sport,
        43_066 => SuspensionClass::Bus,
        other => panic!("class id {other}"),
    }
}

fn close(a: f32, b: f64, rel: f64, what: &str, row: usize) {
    let err = (a as f64 - b).abs();
    assert!(err <= rel * b.abs().max(1e-6), "row {row} {what}: got {a}, table {b}");
}

#[test]
fn s6_2_spring_working_point_free_length_scale_shape_damper() {
        // truck-physics-complete TP15, 6
    let (h, body) = rows(include_str!("data/ocv-phys-spring.tsv"));
    assert_eq!(body.len(), 4608);
    let (s, m, f0, t) = (col(&h, "s"), col(&h, "M"), col(&h, "F0"), col(&h, "T"));
    let (mask, idx, cls, arr) = (col(&h, "mask"), col(&h, "idx"), col(&h, "cls"), col(&h, "arr"));
    let (pd90, dfac, tst) = (col(&h, "pd90"), col(&h, "dfac"), col(&h, "T_st"));
    let (w, k, lf, rreb, shi, c) = (col(&h, "w"), col(&h, "k"), col(&h, "Lfree"), col(&h, "rreb"), col(&h, "shi"), col(&h, "c"));
    for (i, r) in body.iter().enumerate() {
        let class = class_of(r[cls] as u64);
        close(spring_working_point(r[m] as f32, r[s] as f32, class), r[w], 1e-6, "w", i);
        // Each rule is fed the table's own earlier outputs so a miss names one rule.
        let axle = (r[idx] as usize) / 2;
        let steered = (r[mask] as u32) >> axle & 1 == 1;
        // The case's second axle carries 1.3 * F0.
        let f_axle = r[f0] as f32 * if axle == 0 { 1.0 } else { 1.3 };
        let w_tab = r[w] as f32;
        let k_calc = spring_scale(f_axle, w_tab);
        close(k_calc, r[k], 1e-5, "k", i);
        let l_calc = spring_free_length(r[t] as f32, w_tab);
        close(l_calc, r[lf], 1e-6, "Lfree", i);
        assert_eq!(r[tst], r[t], "row {i} T_st");
        let (rr, sh) = damper_shape(class);
        assert_eq!((rr, sh), (r[rreb] as f32, r[shi] as f32), "row {i} damper shape");
        // Global rear factor is fed as 1.25 * pd90 (the printed pd94 is unused).
        let pd90v = r[pd90] as f32;
        let chassis = if r[arr] != 0.0 { Some(r[dfac] as f32) } else { None };
        let cc = damper_coefficient(steered, chassis, pd90v, 1.25 * pd90v, r[k] as f32, f_axle, r[lf] as f32, r[tst] as f32);
        close(cc, r[c], 1e-5, "c", i);
    }
}

#[test]
fn s6_2_spring_working_point_is_half_at_default_stiffness() {
    for class in [SuspensionClass::Heavy, SuspensionClass::Bus, SuspensionClass::Standard, SuspensionClass::Sport] {
        for m in [8_000.0, 40_000.0, 1e9] {
            assert_eq!(spring_working_point(m, 1.0, class), 0.5);
        }
    }
}

#[test]
fn s8_1_drag_forward_speed_only_and_a_zero_counts_as_set() {
    let (h, body) = rows(include_str!("data/ocv-phys-drag.tsv"));
    assert_eq!(body.len(), 8988);
    let (vf, a, dx) = (col(&h, "vf"), col(&h, "A"), col(&h, "dx"));
    let (fx, fy, fz) = (col(&h, "Fx"), col(&h, "Fy"), col(&h, "Fz"));
    for (i, r) in body.iter().enumerate() {
        // The case feeds the direction (dx, 0.5 dx, -1.5 dx); the printed dy, dz are unused; global A is 3.
        let d = r[dx] as f32;
        let f = drag_force(r[a] as f32, 3.0, r[vf] as f32, [d, 0.5 * d, -1.5 * d]);
        for (got, want, name) in [(f[0], r[fx], "Fx"), (f[1], r[fy], "Fy"), (f[2], r[fz], "Fz")] {
            assert!((got as f64 - want).abs() <= 1e-5 * want.abs().max(1e-4), "row {i} {name}: got {got}, table {want}");
        }
    }
}

#[test]
fn s8_1_drag_rule_points() {
        // truck-physics-complete 8.2, 8
    // stock A = 3.0 at 25 m/s: 3 * (625 - 0.1), times the function's 1e-4, against the direction.
    let f = drag_force(-1.0, 3.0, 25.0, unit_velocity([0.0, 0.0, 7.0]));
    assert!((f[2] + 0.18747).abs() < 1e-6 && f[0] == 0.0 && f[1] == 0.0, "{f:?}");
    // A = 0 on the chassis is set: no drag; a negative A falls back to the global value.
    assert_eq!(drag_coefficient(0.0, 3.0), 0.0);
    assert_eq!(drag_coefficient(-1.0, 3.0), 3.0);
    // Dead band: below v_f^2 = 0.1 (about 0.32 m/s) no drag; velocity under 1e-5 gives zero direction.
    assert_eq!(drag_magnitude(3.0, 3.0, 0.3), 0.0);
    assert_eq!(unit_velocity([1e-6, 0.0, 0.0]), [0.0; 3]);
    // Only the signed forward speed is read, squared.
    assert_eq!(drag_magnitude(3.0, 3.0, -12.0), drag_magnitude(3.0, 3.0, 12.0));
}
// Open: TP-19 (drag units on a running game, trailer coupling) stays a stub; TPC-DRAG-SCALE.
