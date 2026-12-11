//! Spring working point, damper coefficient and aerodynamic drag against stored stock tables (spec
//! `truck-physics-complete.md` 6.2, 6.3, 8.1). Column meanings: the spec's 6.2 proof note. Some copies of the
//! spring table name the global damping factor `p_c9` instead of `pd90` (same position).

use wts_drive::data::SuspensionClass;
use wts_drive::phys_rules::*;
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

// The `cls` column is a class-name token; token 0 is "anything else".
fn class_of(id: u64) -> SuspensionClass {
    match id {
        0 => SuspensionClass::Heavy,
        1_687_026_487_773 => SuspensionClass::Standard,
        64_127_613 => SuspensionClass::Sport,
        43_066 => SuspensionClass::Bus,
        other => panic!("class id {other}"),
    }
}

fn spring_shape(r: &TableRow) -> Out {
    let class = class_of(r.get("cls") as u64);
    let w = spring_working_point(r.get("M") as f32, r.get("s") as f32, class);
    let (rr, sh) = damper_shape(class);
    // Each later rule is fed the table's own earlier outputs so a miss names one rule.
    vec![("w", w as f64), ("Lfree", spring_free_length(r.get("T") as f32, r.get("w") as f32) as f64), ("rreb", rr as f64), ("shi", sh as f64), ("T_st", r.get("T"))]
}

fn spring_force(r: &TableRow, pd90: f32) -> Out {
    let axle = r.int("idx") as usize / 2;
    let steered = (r.int("mask") as u32) >> axle & 1 == 1;
    // Spec truck-physics-complete.md line 1538: the second axle in the case carries 1.3 * F0.
    let f_axle = r.get("F0") as f32 * if axle == 0 { 1.0 } else { 1.3 };
    let k = spring_scale(f_axle, r.get("w") as f32);
    let chassis = if r.int("arr") != 0 { Some(r.get("dfac") as f32) } else { None };
    // Spec truck-physics-complete.md lines 1548-1549: the rear factor is 1.25 * pd90 (the printed pd94 is unused).
    let c = damper_coefficient(steered, chassis, pd90, 1.25 * pd90, r.get("k") as f32, f_axle, r.get("Lfree") as f32, r.get("T_st") as f32);
    vec![("k", k as f64), ("c", c as f64)]
}
fn spring_force_a(r: &TableRow) -> Out {
    spring_force(r, r.get("pd90") as f32)
}
fn spring_force_b(r: &TableRow) -> Out {
    spring_force(r, r.get("p_c9") as f32)
}

// 8.1: spec truck-physics-complete.md lines 1833-1838 state the inputs (dx, 0.5 dx, -1.5 dx) and the global A of 3.
fn drag(r: &TableRow) -> Out {
    let d = r.get("dx") as f32;
    let f = drag_force(r.get("A") as f32, 3.0, r.get("vf") as f32, [d, 0.5 * d, -1.5 * d]);
    vec![("Fx", f[0] as f64), ("Fy", f[1] as f64), ("Fz", f[2] as f64)]
}

#[test]
fn spring_and_damper() {
    check_table("truck-physics-complete", "phys-spring", spring_shape, 1e-5);
    check_table("truck-physics-complete", "phys-spring", spring_force_a, 2.0);
    check_table("parts-suspension-step", "phys-spring", spring_shape, 1e-5);
    check_table("parts-suspension-step", "phys-spring", spring_force_b, 2.0);
    check_table("mass-and-centre", "phys-spring", spring_shape, 1e-5);
    check_table("mass-and-centre", "phys-spring", spring_force_b, 2.0);
    check_table("truck-drivetrain", "phys-spring", spring_shape, 1e-5);
    check_table("truck-drivetrain", "phys-spring", spring_force_b, 2.0);
}

#[test]
fn drag_force_rows() {
    check_table("truck-physics-complete", "phys-drag", drag, 1e-5);
    check_table("parts-steering-drag-coupling", "phys-drag", drag, 1e-5);
    check_table("truck-drivetrain", "phys-drag", drag, 1e-5);
}
