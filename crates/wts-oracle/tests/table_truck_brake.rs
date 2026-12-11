//! Brake torque rules against stored stock tables (spec `brake-torque.md` sections 2 to 4 and 9, BT-1 to BT-8).
//! Column meanings are the ones the spec's 9.1 and 9.2 give; each fn is bound to every table folder that stores the same rows.

use wts_drive::brake_torque::*;
use wts_oracle::{check_table, TableRow};

const RPM: f32 = 30.0 / std::f32::consts::PI;
type Out = Vec<(&'static str, f64)>;

fn f(x: f32) -> f64 {
    x as f64
}

// BT-1 (old layout: one diameter, disc flag per row, entries A0 = row flag, A1 = drum, A2 = disc).
fn base_old(r: &TableRow) -> Out {
    let (d, tq, m) = (r.get("diam") as f32, r.get("tq") as f32, r.get("mass") as f32);
    if r.int("nrot") == 0 {
        return ["A0", "A1", "A2", "A5"].into_iter().map(|c| (c, f(base_torque(None, tq, m)))).collect();
    }
    let flags = [r.int("disc") != 0, false, true];
    ["A0", "A1", "A2"].into_iter().zip(flags).map(|(c, disc)| (c, f(rotor_base_torque(d, disc, tq, m)))).collect()
}

// BT-1 (per-axle layout: diameter and disc flag per axle; entries beyond the axle count are 0).
fn base_axle(r: &TableRow) -> Out {
    let (tq, m) = (r.get("tq") as f32, r.get("mass") as f32);
    let n = (r.int("count")).min(3) as usize;
    let mut out = Vec::new();
    for (i, c) in ["A0", "A1", "A2"].into_iter().enumerate() {
        if i < n {
            let rot = if r.int("nrot") == 0 { None } else { Some((r.get(["diam0", "diam1", "diam2"][i]) as f32, r.int(["d0", "d1", "d2"][i]) != 0)) };
            out.push((c, f(base_torque(rot, tq, m))));
        }
    }
    out
}

// BT-2 capacity: axle = wheel / 2, steerable per the axle's own token.
fn tmax_old(r: &TableRow) -> Out {
    let wheel = r.int("wheel") as usize;
    let steer = steerable_axle(r.int("steer0") as u32) && wheel / 2 == 0;
    tmax(r, wheel, steer)
}
fn tmax_axle(r: &TableRow) -> Out {
    let wheel = r.int("wheel") as usize;
    let tok = r.int(["steer0", "steer1", "steer2"][(wheel / 2).min(2)]) as u32;
    tmax(r, wheel, steerable_axle(tok))
}
fn tmax(r: &TableRow, _wheel: usize, steer: bool) -> Out {
    let beta = balance_factor(r.int("player") != 0, steer, r.get("bal") as f32);
    let cap = capacity_base(r.get("btf") as f32, r.get("A") as f32, r.get("kb") as f32, r.get("fade") as f32, r.get("isc") as f32, r.get("W") as f32, beta);
    vec![("Tcap", f(cap * curve_factor(r.get("peak") as f32, r.get("nc") as f32, r.get("w") as f32)))]
}

// BT-3 per-wheel torque with the parking set.
fn wheel_row(r: &TableRow) -> Out {
    let player = r.int("player") != 0;
    let mask = r.int("mask") as u32;
    let mut out = Vec::new();
    for (col, wheel) in [("T_wheel0", 0usize), ("T_wheel1", 1), ("T_wheel2", 2), ("T_wheel5", 5)] {
        let beta = balance_factor(player, wheel / 2 == 0, 1.1);
        let u = wheel_level(r.get("u") as f32, mask >> wheel & 1 == 1, r.get("park") as f32, r.int("pflag") != 0);
        let t = u * capacity_base(1.0, 21000.0, r.get("kb") as f32, 1.0, 1.0, 1.0, beta) * curve_factor(1.5, 250.0, r.get("w") as f32);
        out.push((col, f(t)));
    }
    out
}

fn fade_row(r: &TableRow) -> Out {
    vec![("P", f(fade_factor(r.get("T") as f32, r.get("tmax") as f32)))]
}

fn temp_row(r: &TableRow) -> Out {
    let t = temperature_step(r.get("T0") as f32, r.get("v") as f32, r.get("u") as f32, r.get("dt") as f32, r.get("amb") as f32, r.get("tmax") as f32, r.get("cool") as f32, r.get("warm") as f32);
    vec![("T1", f(t))]
}

fn rho_row(r: &TableRow) -> Out {
    // The game's sign has a rolling wheel with w < 0 for v_x > 0; ours has them equal.
    vec![("rho", f(speed_ratio(-r.get("w") as f32, r.get("r") as f32, r.get("vx") as f32)))]
}

fn abs_with(r: &TableRow, th: (f32, f32)) -> Out {
    let (enabled, gate, vx, w, u, extra) = (r.int("abs") != 0, r.get("gate") as f32, r.get("vx") as f32, r.get("w") as f32, r.get("u") as f32, r.get("extra") as f32);
    let rho = speed_ratio(-w, 0.5, vx);
    let e = anti_slip_decay(extra);
    let (g1, g2) = (abs_gate(gate, rho, th.0, enabled), abs_gate(gate, rho, th.1, enabled));
    let mut out = vec![("gate_first", f(g1)), ("gate_second", f(g2)), ("u_first", f(service_level(g1, u, e))), ("u_second", f(service_level(g2, u, e)))];
    out.push(("extra_after", f(e)));
    out
}
fn abs_row(r: &TableRow) -> Out {
    abs_with(r, abs_thresholds(0.0))
}
fn abs_yaw_row(r: &TableRow) -> Out {
    abs_with(r, abs_thresholds(r.get("yaw") as f32))
}

fn engine_row(r: &TableRow) -> Out {
    let rpm = r.get("rpm_w") as f32 * RPM;
    let (clutch, eb, lvl) = (r.get("clutch") as f32, r.get("eb") as f32, r.get("lvl") as f32);
    let t = if r.int("type") == 1776064420 {
        diesel_engine_brake(clutch, rpm, r.get("idle") as f32, r.get("boost") as f32, r.get("tq") as f32, eb, lvl)
    } else {
        electric_engine_brake(clutch, rpm, r.get("etq") as f32, eb, lvl)
    };
    vec![("T_eb", f(t))]
}

#[test]
fn bt1_base() {
    check_table("brake-torque", "brake-base", base_old, 0.5);
    check_table("brake-torque", "brk-base", base_axle, 0.5);
    check_table("truck-drivetrain", "brk-base", base_axle, 0.5);
    check_table("parts-wheels-tires", "brk-base", base_axle, 0.5);
}

#[test]
fn bt2_capacity() {
    check_table("brake-torque", "brake-tmax", tmax_old, 2.0);
    check_table("brake-torque", "brk-tmax", tmax_axle, 2.0);
    check_table("truck-drivetrain", "brk-tmax", tmax_axle, 2.0);
    check_table("brakes-shifts-coupling", "brk-tmax", tmax_axle, 2.0);
    check_table("parts-wheels-tires", "brk-tmax", tmax_axle, 2.0);
}

#[test]
fn bt3_wheel_torque() {
    check_table("brake-torque", "brake-wheel", wheel_row, 1.0);
    check_table("coupling-complete", "brake-wheel", wheel_row, 1.0);
}

#[test]
fn bt4_fade() {
    check_table("brake-torque", "brake-fade", fade_row, 1e-6);
    check_table("brake-torque", "brk-fade", fade_row, 1e-6);
    check_table("brakes-shifts-coupling", "brk-fade", fade_row, 1e-6);
}

#[test]
fn bt5_temperature() {
    check_table("brake-torque", "brake-temp", temp_row, 5e-3);
    check_table("brake-torque", "brk-temp", temp_row, 5e-3);
    check_table("truck-drivetrain", "brk-temp", temp_row, 5e-3);
    check_table("parts-wheels-tires", "brk-temp", temp_row, 5e-3);
}

#[test]
fn bt6_speed_ratio() {
    check_table("brake-torque", "brake-rho", rho_row, 1e-4);
}

// The ABS cases use wheel radius 0.5 in the table; brake-torque.md does not state the radius those cases ran with.
#[test]
#[ignore = "reader question 12-10: wheel radius of the brake-abs, brk-abs and snapphys-abs-yaw cases (0.5 was chosen to match)"]
fn bt7_abs() {
    check_table("brake-torque", "brake-abs", abs_row, 1e-4);
    check_table("truck-drivetrain", "brk-abs", abs_row, 1e-4);
    check_table("brakes-shifts-coupling", "brk-abs", abs_row, 1e-4);
    check_table("brake-torque", "snapphys-abs-yaw", abs_yaw_row, 1e-4);
}

#[test]
fn bt8_engine_brake() {
    check_table("brake-torque", "brake-engine", engine_row, 1e-2);
}

// 3.2 / 9.4 item 1: the sweep varies K (scales K * h; h = 33.485 m is stated in brake-torque.md line 402); our K is the constant 19.
fn ambient_row(r: &TableRow) -> Out {
    let h = r.get("K") as f32 * 33.485 / 19.0;
    vec![("amb", f(ambient_temperature(r.get("base") as f32, h)))]
}

#[test]
fn bt_ambient() {
    check_table("brake-torque", "snapphys-ambient", ambient_row, 2e-3);
}
