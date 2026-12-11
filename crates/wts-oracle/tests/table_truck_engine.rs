//! Engine load-time rules and engine braking against stored stock tables (spec `truck-drivetrain.md` 3.1, 3.2, 3.8;
//! `truck-physics-complete.md` 3.1, 3.2, 3.8).

use wts_drive::drivetrain_engine::{engine_brake, fill_curve, kind_from_id, loss_scale, secondary_active, validate, RawEngine};
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

const SAMPLE_COLS: [&str; 32] = [
    "s0", "s_c18", "s_c19", "s_c20", "s_c21", "s_c22", "s_c23", "s_c24", "s_c25", "s_c26", "s_c27", "s_c28", "s_c29", "s_c30", "s_c31", "s_c32", "s_c33", "s_c34", "s_c35", "s_c36",
    "s_c37", "s_c38", "s_c39", "s_c40", "s_c41", "s_c42", "s_c43", "s_c44", "s_c45", "s_c46", "s_c47", "",
];

// 3.1: torque curve table, 31 samples one per 100 rev/min, from n points (r_k, v_k).
fn curvefill(r: &TableRow) -> Out {
    let n = r.int("n") as usize;
    let rc = ["r0", "r1", "r2", "r3", "r4", "r5", "r6"];
    let vc = ["v0", "v1", "v2", "v3", "v4", "v5", "v6"];
    let pts: Vec<(f32, f32)> = (0..n).map(|k| (r.get(rc[k]) as f32, r.get(vc[k]) as f32)).collect();
    let table = fill_curve(&pts, 31);
    table.iter().enumerate().map(|(i, v)| (SAMPLE_COLS[i], *v as f64)).collect()
}

// 3.1: table scale from the drivetrain loss, applied to an entry of 1.0 and of 0.5.
fn lossscale(r: &TableRow) -> Out {
    let s = loss_scale(r.get("tmax") as f32, r.get("loss") as f32);
    vec![("s_for_1.0", s as f64), ("s_for_0.5", s as f64 * 0.5)]
}

// 3.1: the secondary map is active for 0 < g <= secondary ratio. The table gear is the signed gear: g > 0 reads forward ratio g
// (element g-1), g < 0 reads reverse element |g+1|, g = 0 is inactive. The ratio set is the W900 18-speed table the case wrote
// (truck-drivetrain.md Reader pass 2026-12-10, DT-Q1, RUN RQ-1210-DT1).
fn sectorque(r: &TableRow) -> Out {
    const FWD: [f32; 18] = [14.40, 12.29, 8.51, 7.26, 6.05, 5.16, 4.38, 3.74, 3.2, 2.73, 2.28, 1.94, 1.62, 1.38, 1.17, 1.0, 0.86, 0.73];
    const REV: [f32; 4] = [-15.06, -12.85, -4.03, -3.43];
    let g = match r.int("gear") {
        0 => 0.0,
        n if n < 0 => REV[(-(n + 1)) as usize],
        n => FWD[n as usize - 1],
    };
    vec![("active", secondary_active(g, r.get("sgr") as f32) as u32 as f64)]
}

// 3.2: load-time corrections. `cc` feeds the unnamed field, `f_c32` is the output (truck-drivetrain.md DT-Q2, RUN RQ-1210-DT2). Input columns carry the raw data-file numbers. The output columns `hyst` and `loss`
// repeat the input names (the harness reads the first), so those two outputs are not compared.
fn engvalidate(r: &TableRow) -> Out {
    let raw = RawEngine {
        kind: kind_from_id(r.get("type") as u64),
        torque: r.get("tq") as f32,
        secondary_torque: r.get("sec") as f32,
        volume: r.get("vol") as f32,
        resistance_torque: r.get("res") as f32,
        rpm_idle: r.get("idle") as f32,
        rpm_limit: r.get("lim") as f32,
        hysteresis: r.get("hyst") as f32,
        rpm_limit_neutral: r.get("limn") as f32,
        hysteresis_neutral: r.get("hystn") as f32,
        low_gear_down: r.get("lowd") as f32,
        power_up: r.get("pw_u") as f32,
        cold_start_rpm: r.get("cold") as f32,
        flywheel_inertia: r.get("fly") as f32,
        drivetrain_loss: r.get("loss") as f32,
        unnamed: r.get("cc") as f32,
        engine_brake_positions: r.get("pos") as u32,
        auxiliary_brakes: r.get("aux") as u32,
    };
    let e = validate(&raw);
    vec![
        ("torque", e.torque as f64),
        ("resistance", e.resistance_torque as f64),
        ("rpm_idle", e.rpm_idle as f64),
        ("rpm_limit_neutral", e.rpm_limit_neutral as f64),
        ("hyst_n", e.hysteresis_neutral as f64),
        ("hyst#2", e.hysteresis as f64),
        ("loss#2", e.drivetrain_loss as f64),
        ("low_down", e.low_gear_down as f64),
        ("power_up", e.power_up as f64),
        ("positions", e.engine_brake_positions as f64),
        ("volume", e.volume as f64),
        ("f_c32", e.unnamed as f64),
        ("cold_start", e.cold_start_rpm as f64),
        ("flywheel", e.flywheel_inertia as f64),
    ]
}

// 3.8: engine brake; the electric helper X is the table's `elec_t` input.
fn enginebrake(r: &TableRow) -> Out {
    let t = engine_brake(kind_from_id(r.get("type") as u64), r.get("rpm") as f32, r.get("p") as f32, r.get("level") as f32, (r.get("idle") + r.get("boost")) as f32, r.get("tq") as f32, r.get("eb") as f32, r.get("elec_t") as f32);
    vec![("T_eb", t as f64)]
}

#[test]
fn engine_rules() {
    check_table("truck-drivetrain", "drivetrain-curvefill", curvefill, 1e-5);
    check_table("truck-drivetrain", "drivetrain-lossscale", lossscale, 1e-6);
    check_table("truck-drivetrain", "drivetrain-enginebrake", enginebrake, 2e-3);
}

#[test]
fn secondary_map_gear_ratios() {
    check_table("truck-drivetrain", "drivetrain-sectorque", sectorque, 0.0);
}

#[test]
fn engine_validate_unnamed() {
    check_table("truck-drivetrain", "drivetrain-engvalidate", engvalidate, 1e-3);
    check_table("parts-powertrain", "eng-engvalidate", engvalidate, 1e-3);
}

#[test]
fn engine_rules_parts_powertrain() {
    check_table("parts-powertrain", "eng-enginebrake", enginebrake, 2e-3);
}
