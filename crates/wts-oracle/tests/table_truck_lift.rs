//! Lift-axle object rules against stored stock tables (spec `paint-and-lift-axle.md` 10.1 to 10.3).

use wts_drive::lift_axle_rules::*;
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

fn autorule(r: &TableRow) -> Out {
    // With no coupled trailer the truck reports mass 0 (spec 10.1).
    let m = if r.int("has_trl") == 0 { 0.0 } else { r.get("mass") as f32 };
    vec![("lower", auto_lower(r.int("cvar") != 0, m, r.get("v") as f32) as u32 as f64)]
}

fn step(r: &TableRow) -> Out {
    let mut state = r.int("state") as u32;
    let mut l = [r.get("f0") as f32, r.get("f1") as f32];
    let moving = lift_step(&mut state, &mut l, r.int("mask") as u32, r.get("dt_us") as f32 / 1.0e6, r.int("instant") != 0);
    vec![("f0_after", l[0] as f64), ("f1_after", l[1] as f64), ("state_after", state as f64), ("moving", moving as u32 as f64)]
}

fn set(r: &TableRow) -> Out {
    let mut l = [0.0f32; 3];
    let s = lift_set(r.int("state") as u32, &mut l, r.int("mask") as u32);
    vec![("state_after", s as f64), ("f0", l[0] as f64), ("f1", l[1] as f64), ("f2", l[2] as f64)]
}

fn init(r: &TableRow) -> Out {
    let flags = [r.int("l0") != 0, r.int("l1") != 0, r.int("l2") != 0, r.int("l3") != 0];
    let liftable = &flags[..(r.int("la_len") as usize).min(4)];
    let (count, mask) = lift_init(r.int("wheels") as u32, liftable, r.int("pre_mask") as u32);
    vec![("count", count as f64), ("mask", mask as f64), ("state", 0.0), ("f0", 0.0), ("f3", 0.0)]
}

#[test]
fn lift_axle_object() {
    check_table("paint-and-lift-axle", "paintlift-autorule", autorule, 0.0);
    check_table("parts-suspension-step", "mass-paintlift-autorule", autorule, 0.0);
    check_table("parts-suspension-step", "susp2-mass-paintlift-autorule", autorule, 0.0);
    check_table("paint-and-lift-axle", "paintlift-step", step, 1e-6);
    check_table("parts-steering-drag-coupling", "mass-paintlift-step", step, 1e-6);
    check_table("parts-steering-drag-coupling", "susp2-mass-paintlift-step", step, 1e-6);
    check_table("parts-suspension-step", "mass-paintlift-step", step, 1e-6);
    check_table("parts-suspension-step", "susp2-mass-paintlift-step", step, 1e-6);
    check_table("paint-and-lift-axle", "paintlift-set", set, 0.0);
    check_table("paint-and-lift-axle", "paintlift-init", init, 0.0);
}
