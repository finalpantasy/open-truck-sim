//! Driver-body head movement of the cab view behind `--cam-physics` (cameras-complete IC-P1a, IC-P1c, IC-P1d, IC-P1e and
//! IC-A: stock `g_cam_physics` 1, value 1.0). The model is the spring-damper pair of `interior_eye::body_step` (RK4) with the
//! constants of `cam_look::body_constants` and the limits of `cam_look::clamp_body`; the head displacement is
//! `cam_look::head_physics`. One update per simulation tick (60 Hz, the 0.016666 s step of IC-P1d).
//!
//! Stubs, each a question in `notes/reader-questions.md` (no value chosen here):
//! - IC-P1a.5 angular term of the pitch forcing (local angular acceleration about the lateral axis): weight and sign not
//!   stated, so it is 0. Pitch forcing is a_longitudinal / L only.
//! - IC-P1a.6 lean (roll of the head): the sign convention of the two steering values is not stated, so lean is 0 and the
//!   roll quaternion stays identity.
//! - IC-P1b.1 `seat_type` census: our truck data does not carry the interior accessory's `seat_type`, so set A (key absent,
//!   IC-P1b) is used for every truck.
//! - The cab body's own velocity (rest displacement plus suspension swing) is not modeled; the chassis velocity stands in.
use crate::cam_look::{body_constants, clamp_body, head_physics, height_forcing, seat_is_air};
use crate::fly::play::interior_eye::{BODY_STEP, body_fade, body_step};
use glam::{Quat, Vec3};
use std::sync::Mutex;

/// `g_cam_physics_value` stock default (IC-P1d: the update runs only above 0.01).
pub const PHYSICS_VALUE: f64 = 1.0;
/// Stock unit factors of `physics_interior_camera_data` (IC-P1): length, pitch stiffness, height stiffness, pitch damping,
/// height damping.
const FACTORS: (f64, f64, f64, f64, f64) = (1.0, 1.0, 0.55, 0.5, 0.4);
/// A jump of the truck origin beyond this many metres in one tick is a placement, not driving: the model resets (IC-P1a.4: g
/// and the state start at 0 "at every reset of the model"). Not a spec number: it only tells a teleport from a drive.
const MOVED: f64 = 5.0;

struct Body {
    on: bool,
    /// (theta, h, theta rate, h rate).
    y: [f64; 4],
    /// IC-P1a.4 fade gain.
    g: f64,
    /// IC-P1a.5 filtered vertical acceleration.
    a_filt: f64,
    last_tick: u64,
    last_vel: Option<[f32; 3]>,
    last_pos: [f64; 3],
}

static BODY: Mutex<Body> = Mutex::new(Body { on: false, y: [0.0; 4], g: 0.0, a_filt: 0.0, last_tick: 0, last_vel: None, last_pos: [0.0; 3] });

fn body() -> std::sync::MutexGuard<'static, Body> {
    BODY.lock().unwrap_or_else(|e| e.into_inner())
}

/// `--cam-physics` is on.
pub fn enable() {
    body().on = true;
}

/// One step of the model (IC-P1a.5 to IC-P1a.8) with the local acceleration `a` (m/s^2, x right, y up, z back as the vehicle
/// frame -Z forward).
fn step(b: &mut Body, a: Vec3, k: [f64; 4], l: f64) {
    let (f, fh) = height_forcing(b.a_filt, f64::from(a.y));
    b.a_filt = f;
    b.y = body_step(b.y, k, [f64::from(a.z) / l, fh], BODY_STEP); // IC-P1c.1, IC-P1c.2 with the forcing of IC-P1a.5 (angular term: stub)
    clamp_body(&mut b.y); // IC-P1a.8
    b.g = body_fade(b.g); // IC-P1a.4
}

/// The head displacement in vehicle space (IC-P1e 4) for the latest simulation state. `interior` false: the cab camera is not
/// shown, zero. Zero too when the flag is off.
pub fn frame(interior: bool, tick: u64, position: [f64; 3], velocity: [f32; 3], rot: Quat) -> Vec3 {
    let mut b = body();
    if !b.on {
        return Vec3::ZERO;
    }
    let (kk, l) = {
        let (len, k) = body_constants(FACTORS.0, FACTORS.1, FACTORS.2, FACTORS.3, FACTORS.4, seat_is_air(None));
        (k, len)
    };
    let moved = (0..3).map(|i| (position[i] - b.last_pos[i]).powi(2)).sum::<f64>().sqrt() > MOVED * f64::from(tick.saturating_sub(b.last_tick).max(1) as u32);
    b.last_pos = position;
    if moved || b.last_vel.is_none() {
        b.y = [0.0; 4];
        b.g = 0.0;
        b.a_filt = 0.0;
        b.last_vel = Some(velocity);
        b.last_tick = tick;
    } else if tick > b.last_tick {
        // IC-P1d: the body steps with the physics world, 60 Hz; more than one tick since the last look share the velocity change.
        let n = (tick - b.last_tick).min(8) as u32;
        let prev = Vec3::from(b.last_vel.unwrap_or(velocity));
        let a = rot.inverse() * ((Vec3::from(velocity) - prev) / (n as f32 * BODY_STEP as f32)); // IC-P1a.5: rotated into the cab's local frame
        for _ in 0..n {
            step(&mut b, a, kk, l);
        }
        b.last_vel = Some(velocity);
        b.last_tick = tick;
    }
    if !interior {
        return Vec3::ZERO;
    }
    let (d, _q) = head_physics(true, PHYSICS_VALUE, b.g, l, 0.0, b.y[0], b.y[1], 0.0, 0.0); // IC-P1e 2 to 4: s = value x g; lean 0: stub (IC-P1a.6 sign)
    Vec3::new(d[0] as f32, d[1] as f32, d[2] as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    static ONE: Mutex<()> = Mutex::new(());
    fn fresh() -> std::sync::MutexGuard<'static, ()> {
        let g = ONE.lock().unwrap_or_else(|e| e.into_inner());
        *body() = Body { on: true, y: [0.0; 4], g: 0.0, a_filt: 0.0, last_tick: 0, last_vel: None, last_pos: [0.0; 3] };
        g
    }

    #[test]
    // IC-P1e worked example: theta 0.05, h 0.02, lean 0.00998, L 0.2, v 1, g 1 -> x 0.001996, z 0.009996, y 0.019740
    fn ic_p1e_worked_example() {
        let (d, q) = head_physics(true, 1.0, 1.0, 0.2, 0.00998, 0.05, 0.02, 0.0, 0.0);
        assert!((d[0] - 0.001996).abs() < 1e-6 && (d[2] - 0.009996).abs() < 1e-6 && (d[1] - 0.019740).abs() < 1e-6, "{d:?}");
        assert!((q[0] - 0.9999876).abs() < 1e-6 && (q[3] - 0.004990).abs() < 1e-6, "{q:?}");
    }

    #[test]
    // IC-P1a.4: the gain needs 301 updates; at rest the head does not move
    fn rest_and_fade() {
        let _g = fresh();
        let at = |t: u64| frame(true, t, [0.0; 3], [0.0; 3], Quat::IDENTITY);
        for t in 1..=400 {
            assert_eq!(at(t), Vec3::ZERO, "tick {t}");
        }
        assert!((body().g - 1.0033).abs() < 1e-3);
    }

    #[test]
    // IC-P1a.5, IC-P1a.8: a hard stop (12 m/s^2 from 11.4 m/s forward) moves the head forward (vehicle -Z), at most the backward
    // pitch stop 8 deg of L = 0.2 m (0.0278 m), and drops it less than the 0.16 m height limit
    fn hard_stop_moves_head_forward() {
        let _g = fresh();
        let mut z_min = 0.0f32;
        let mut v = 11.4f32;
        for t in 1..=600u64 {
            if t > 301 && v > 0.0 {
                v = (v - 12.0 / 60.0).max(0.0);
            }
            let d = frame(true, t, [0.0; 3], [0.0, 0.0, -v], Quat::IDENTITY);
            z_min = z_min.min(d.z);
        }
        assert!(z_min < -0.02 && z_min >= -0.0279 - 1e-4, "{z_min}");
    }

    #[test]
    // a jump of the origin resets the model (IC-P1a.4: g back to 0)
    fn teleport_resets() {
        let _g = fresh();
        for t in 1..=100u64 {
            frame(true, t, [0.0; 3], [0.0; 3], Quat::IDENTITY);
        }
        assert!(body().g > 0.3);
        frame(true, 101, [1000.0, 0.0, 0.0], [0.0; 3], Quat::IDENTITY);
        assert_eq!(body().g, 0.0);
    }

    #[test]
    fn off_is_zero() {
        let _g = fresh();
        body().on = false;
        assert_eq!(frame(true, 5, [0.0; 3], [0.0, 0.0, -9.0], Quat::IDENTITY), Vec3::ZERO);
    }
}
