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

// Anti-slip step (truck-physics-complete GA-7.1, N1): six powered rear wheels of radius 0.5 with the same ground speed
// `vx` (wheel frame, forward negative) and spin `w`, starting requests `extra`; `trq` is each wheel's full-pedal brake
// torque, `bk` its tire torque, the drive torque is 1 and `lim` the throttle limit before the step. `u0`, `u1` are the
// first pair's brake levels with pedal `u` and gate `gate`.
fn antislip(r: &TableRow) -> Out {
    use wts_drive::anti_slip::{step, AsrIn, AsrWheel};
    let (vx, w) = (r.get("vx") as f32, r.get("w") as f32);
    let rho = if vx.abs() > 0.5 { -w * 0.5 / vx } else { 1.0 };
    let wheel = AsrWheel { rho, powered: true, rear: true, brake_full: r.get("trq") as f32, tire_torque: r.get("bk") as f32 };
    let i = AsrIn {
        speed: r.get("spd") as f32,
        steer: r.get("steer") as f32,
        lock_deg: r.get("lock") as f32,
        wheelbase: r.get("wb") as f32,
        yaw_rate: r.get("yaw") as f32,
        drive: 1.0,
        m: r.get("lim") as f32,
        player: r.int("notplayer") == 0,
    };
    let mut q = [r.get("extra") as f32; 6];
    let m = step(&i, &[wheel; 6], &mut q);
    let (u, gate) = (r.get("u") as f32, r.get("gate") as f32);
    let level = |e: f32| ((e + u).clamp(0.0, 1.0) * gate) as f64;
    let mut out: Out = ["e0", "e1", "e2", "e3", "e4", "e5"].into_iter().zip(q).map(|(n, v)| (n, v as f64)).collect();
    out.extend([("u0", level(q[0])), ("u1", level(q[1])), ("lim_after", m as f64)]);
    out
}

#[test]
fn anti_slip_rows() {
    check_table("truck-drivetrain", "drt-antislip", antislip, 1e-5);
}

#[test]
fn wet_grip_rows() {
    check_table("damage-effects", "dmg-grip", grip, 1e-6);
    check_table("truck-drivetrain", "tire-weather", grip, 1e-6);
}
