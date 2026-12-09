//! Interior camera (cam1) numbers from `A:/dev/wts-re/specs/interior-camera.md`: the field of view with its speed and
//! zoom terms, the look sensitivity and the look limits. Position shift by yaw range, horizon lock and head motion are NOT
//! built (spec sections 2, 4, 6, 7: axes, signs and tables are undecoded). Also not built: the seat adjustment (range
//! unknown, default 0), the per-range pitch limits (the unit's top-level ones are used), camreset and the look presets.
//! Nothing here has been compared with a stock reading yet.
//!
//! Hooks: `set_unit` (truck_model.rs, when the truck loads), `device_event` (play.rs, raw middle button = zoom),
//! `step` (play.rs, once a frame) and `clamp_look` (controls.rs, after each look change).

use std::sync::Mutex;
use winit::event::{DeviceEvent, ElementState};


/// `speed_fov_change_factor` for every truck unit (code default; no truck unit sets it).
const SPEED_FACTOR: f64 = 1.2;
/// `zoom_fov_factor` and `zoom_speed` (code defaults).
const ZOOM_FACTOR: f64 = 0.5;
const ZOOM_SPEED: f64 = 2.5;
/// Largest horizontal field of view, degrees.
const FOV_CAP: f64 = 120.0;
/// `g_cam_fov_speed` default.
const G_FOV_SPEED: f64 = 1.0;
/// `c_msens`, the profile default of the mouse sensitivity.
const C_MSENS: f64 = 0.33;
/// The look stick turns this many degrees a second at full deflection (1 rad/s).
pub const STICK_DEG_S: f64 = 57.295_779_5;
/// Raw mouse button id of the middle button (`camzoom` default). `g_cam_interior_zoom` 0 means hold.
const ZOOM_BUTTON: u32 = 2;

/// The truck's interior camera unit, as read from `def/camera/units/interior_*.sui`.
#[derive(Clone, Copy, Debug)]
pub struct Unit {
    /// `camera_fov`: horizontal degrees at 4:3.
    pub fov: f64,
    pub mouse_sensitivity: f64,
    pub right_limit: f64,
    pub left_limit: f64,
    pub up_limit: f64,
    pub down_limit: f64,
    /// `mouse_up_down_default`: the pitch the head starts at, degrees (negative = looking down).
    pub pitch_default: f64,
}

impl Default for Unit {
    fn default() -> Self {
        Unit { fov: 70.0, mouse_sensitivity: 0.3, right_limit: -180.0, left_limit: 210.0, up_limit: 63.0, down_limit: -53.0, pitch_default: -3.0 }
    }
}

struct State {
    unit: Unit,
    /// Field-of-view multiplier, moves toward its target at `ZOOM_SPEED` a second.
    mult: f64,
    zoom: bool,
}

static STATE: Mutex<State> = Mutex::new(State { unit: Unit { fov: 70.0, mouse_sensitivity: 0.3, right_limit: -180.0, left_limit: 210.0, up_limit: 63.0, down_limit: -53.0, pitch_default: -3.0 }, mult: 1.0, zoom: false });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The loaded truck's unit.
pub fn set_unit(unit: Unit) {
    println!("truck model: interior camera {unit:?}");
    let mut s = state();
    s.unit = unit;
    s.mult = 1.0;
}

/// Degrees of head turn per count of mouse motion: the unit's `mouse_sensitivity` times `c_msens`.
pub fn mouse_deg() -> f64 {
    state().unit.mouse_sensitivity * C_MSENS
}

/// The middle mouse button held zooms.
pub fn device_event(event: &DeviceEvent) {
    if let DeviceEvent::Button { button: ZOOM_BUTTON, state: st } = event {
        state().zoom = *st == ElementState::Pressed;
    }
}

/// Vertical angle of a 4:3 picture whose horizontal angle is `h`, degrees.
pub fn vertical(h: f64) -> f64 {
    2.0 * ((h.to_radians() * 0.5).tan() * 0.75).atan().to_degrees()
}

/// Target multiplier at `speed` m/s (spec 3): fov = base + (factor - 1) * g * min(kmh / 200, 1) * 60 degrees.
fn target(base: f64, speed: f64, zoom: bool) -> f64 {
    if zoom {
        return ZOOM_FACTOR;
    }
    let s = (speed.abs() * 3.6 * 0.005).min(1.0);
    1.0 + (SPEED_FACTOR - 1.0) * G_FOV_SPEED * s * (60.0 / base)
}

/// One frame: moves the multiplier toward its target (at most `ZOOM_SPEED` a second) and returns the ratio of the
/// current vertical field of view to the one at rest. Only the interior camera calls this.
pub fn step(speed: f64, dt: f64) -> f64 {
    let mut s = state();
    let base = s.unit.fov;
    let want = target(base, speed, s.zoom);
    let d = ZOOM_SPEED * dt;
    s.mult += (want - s.mult).clamp(-d, d);
    let h = (s.mult * base).min(FOV_CAP);
    vertical(h) / vertical(base)
}

/// The look limits in force, as (yaw min, yaw max, pitch min, pitch max) relative to the head's rest pose, in our
/// conventions: yaw positive to the right, pitch positive up (spec 5: the spec's yaw is positive to the left; the
/// view edge, not the center, stops at the limit). The view angles are the current ones at 4:3.
pub fn limits() -> (f64, f64, f64, f64) {
    let s = state();
    let u = s.unit;
    let h = (s.mult * u.fov).min(FOV_CAP);
    let (hh, vh) = (h * 0.5, vertical(h) * 0.5);
    let (lo, hi) = (u.right_limit + hh, u.left_limit - hh); // spec yaw, left positive
    (-hi, -lo, u.down_limit + vh - u.pitch_default, u.up_limit - vh - u.pitch_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state is global: one test at a time.
    static ONE: Mutex<()> = Mutex::new(());

    #[must_use]
    fn fresh() -> std::sync::MutexGuard<'static, ()> {
        let g = ONE.lock().unwrap_or_else(|e| e.into_inner());
        set_unit(Unit::default());
        state().zoom = false;
        g
    }

    #[test]
    fn two_hundred_km_h_adds_twelve_degrees() {
        let _g = fresh();
        for _ in 0..200 {
            step(200.0 / 3.6, 0.05);
        }
        let s = state();
        assert!((s.mult * s.unit.fov - 82.0).abs() < 1e-9, "{}", s.mult * s.unit.fov);
    }

    #[test]
    fn at_rest_the_ratio_is_one() {
        let _g = fresh();
        assert!((step(0.0, 0.016) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn zoom_halves_the_fov_in_a_fifth_of_a_second() {
        let _g = fresh();
        state().zoom = true;
        for _ in 0..12 {
            step(0.0, 0.02);
        }
        assert!((state().mult - 1.0).abs() > 0.4);
        step(0.0, 0.02);
        assert!((state().mult * 70.0 - 35.0).abs() < 1e-9);
        state().zoom = false;
        step(0.0, 0.1);
        assert!((state().mult - 0.75).abs() < 1e-9);
    }

    #[test]
    fn multiplier_is_rate_limited_and_capped() {
        let _g = fresh();
        step(1000.0, 0.02);
        assert!((state().mult - 1.05).abs() < 1e-9); // 0.05 a step, not the 1.17 target in one go
        set_unit(Unit { fov: 119.0, ..Unit::default() });
        for _ in 0..100 {
            step(100.0, 0.05);
        }
        assert!(((state().mult * 119.0).min(FOV_CAP) - FOV_CAP).abs() < 1e-9);
        assert!((step(100.0, 0.05) - vertical(FOV_CAP) / vertical(119.0)).abs() < 1e-9);
    }

    #[test]
    fn hundred_counts_turn_9_9_degrees() {
        let _g = fresh();
        assert!((100.0 * mouse_deg() - 9.9).abs() < 1e-9);
    }

    #[test]
    fn limits_stop_the_view_edge() {
        let _g = fresh();
        let (ymin, ymax, pmin, pmax) = limits();
        // 389: spec yaw from -180 + 35 = -145 (right) to 210 - 35 = 175 (left); ours is right-positive.
        assert!((ymax - 145.0).abs() < 1e-9 && (ymin + 175.0).abs() < 1e-9, "{ymin} {ymax}");
        let v = vertical(70.0) / 2.0;
        assert!((pmax - (63.0 - v + 3.0)).abs() < 1e-9 && (pmin - (-53.0 + v + 3.0)).abs() < 1e-9);
    }
}
