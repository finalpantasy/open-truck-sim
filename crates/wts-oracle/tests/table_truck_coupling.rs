//! Wheel brake torque from the vehicle brake values (spec `coupling-complete.md` 11.7) and the wet-grip factor
//! (`damage-effects.md` 2.5, same formula as `truck-physics-complete.md` 5.2) against stored stock tables.

use wts_drive::coupling::wheel_brake_torque;
use wts_drive::tire_slip::weather_grip;
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

// u = f * clamp(L + d, 0, 1) with f 1 and d 0 here; parking wheels take max(u, hold ? 1 : park). `mask` bit i marks wheel i
// as a parking-brake wheel.
fn wheelbrake(r: &TableRow) -> Out {
    let t = |wheel: u32| {
        wheel_brake_torque(r.get("u") as f32, r.get("park") as f32, r.int("hold") != 0, 1.0, 0.0, r.int("mask") >> wheel & 1 == 1, r.get("cap") as f32) as f64
    };
    vec![("torque_w0_park_wheel", t(0)), ("torque_w1_other", t(1))]
}

fn grip(r: &TableRow) -> Out {
    vec![("W", weather_grip(r.get("wet") as f32, r.get("spd") as f32, r.get("wg") as f32, (r.get("xa") + r.get("xb")) as f32) as f64)]
}

#[test]
fn wheel_brake_torque_rows() {
    check_table("coupling-complete", "coupling-wheelbrake", wheelbrake, 1e-2);
}

#[test]
fn wet_grip_rows() {
    check_table("damage-effects", "dmg-grip", grip, 1e-6);
    check_table("truck-drivetrain", "tire-weather", grip, 1e-6);
}
