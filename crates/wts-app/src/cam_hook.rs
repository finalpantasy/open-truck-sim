//! Cab horizon lock, look presets and auto-center. The eye stays attached to the truck.
//! Only the view orientation receives the horizon correction (cameras-complete HL-4).
use crate::cam_look::horizon_correction;
use glam::Quat;

/// Stock default of `g_camera_horizon_lock` (cameras-complete 4.7).
pub const HORIZON_LOCK: f64 = 0.5;

/// The truck's rotation with the horizon-lock correction applied (HL-4 with the physical head rotation off).
pub fn locked(rot: Quat, lock: f64) -> Quat {
    let c = horizon_correction([f64::from(rot.w), f64::from(rot.x), f64::from(rot.y), f64::from(rot.z)], lock);
    rot * Quat::from_xyzw(c[1] as f32, c[2] as f32, c[3] as f32, c[0] as f32).normalize()
}

/// Renderer angles (right, down, clockwise) for the stock cab view before look offsets.
/// cameras-complete HL-1 to HL-4 [code], CAM-K6 [measured].
pub fn cab_angles(body: Quat) -> (f64, f32, f64) {
    let view = locked(body, HORIZON_LOCK);
    let fwd = view * glam::Vec3::NEG_Z;
    let yaw = f64::from(fwd.x).atan2(f64::from(-fwd.z)).to_degrees();
    let down = -fwd.y.clamp(-1.0, 1.0).asin().to_degrees();
    (yaw, down, roll_of(view))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    // CAM-K6 [measured], Western Star 57X, 3 degrees down at rest.
    #[test]
    fn cab_matches_climb_descent_and_flat_at_default_lock() {
        for (pitch, elevation) in [(3.06_f32, -1.47), (-4.21, -5.11), (-1.04, -3.52)] {
            let (yaw, down, roll) = cab_angles(Quat::from_rotation_x(pitch.to_radians()));
            assert!((-3.0 - down - elevation).abs() < 0.01);
            assert_eq!((yaw, roll), (0.0, 0.0));
        }
    }

    fn pitch_deg(q: Quat) -> f32 { (q * Vec3::NEG_Z).y.asin().to_degrees() }
    #[test]
    // cameras-complete HL-4 single-axis anchor: pitch 40 deg, lock 0.5 corrects 16.05 deg
    fn nose_up_forty_is_cancelled_by_about_sixteen() {
        let up = Quat::from_rotation_x(40f32.to_radians());
        assert!((pitch_deg(up) - 40.0).abs() < 1e-3);
        let after = pitch_deg(locked(up, 0.5));
        assert!((after - (40.0 - 16.05)).abs() < 0.1, "{after}");
    }
    #[test]
    // HL-2: lock <= 0 skips the step; heading alone is not corrected (HL-1, HL-4)
    fn off_and_heading_only_change_nothing() {
        let q = Quat::from_rotation_y(1.0) * Quat::from_rotation_x(0.3);
        assert!(locked(q, 0.0).abs_diff_eq(q, 1e-6));
        let h = Quat::from_rotation_y(2.0);
        assert!(locked(h, 0.5).abs_diff_eq(h, 1e-5));
    }
}

// ---- look presets (IC-L7 correction 12-10, preset table [measured]) and auto-center (AC-1 to AC-3) ----

use crate::cam_look::{clamp_default, reset_look, AutoCenter, Blend, Limits};
use std::sync::Mutex;
use winit::keyboard::KeyCode;

/// Built-in preset table, yaw in degrees as quaternion yaw (positive = left; cameras-complete IC-L7 correction): lookpos1..6
/// = indices 0..5; every stock unit holds these (no unit sets `look_presets_defaults`), pitch offsets all 0.
pub const PRESET_YAW_DEG: [f64; 6] = [0.0, -40.0, 20.0, -70.0, 70.0, -20.0];
/// Key of lookpos1..6 (Forward 5, Up Right 9, Up Left 7, Right 6, Left 4, Up Middle 8). Key-to-index order is [inferred] in
/// the spec (RUN CAM-K5 confirms the command ids, not the keys).
pub const PRESET_KEYS: [KeyCode; 6] = [KeyCode::Numpad5, KeyCode::Numpad9, KeyCode::Numpad7, KeyCode::Numpad6, KeyCode::Numpad4, KeyCode::Numpad8];

/// `g_cam_auto_center_delay` stock default: 0 = auto-center off (AC-1).
pub const AUTO_CENTER_DELAY: f64 = 0.0;

/// Look offset (yaw right, pitch up, degrees, relative to the rest pose) a preset asks for. Unit default yaw is 0 and the
/// target pitch is the unit default plus table pitch 0, i.e. the rest pose (the glide speed `g_cam_auto_move_speed` 0 is a
/// snap; a nonzero speed is not wired, spec 4.5). Mirrored views are not wired (mirrors.rs owns that flag).
pub fn preset_target(i: usize) -> Option<(f64, f64)> {
    PRESET_YAW_DEG.get(i).map(|y| (-y, 0.0))
}

/// Look (yaw right, pitch up, degrees) a switch or teleport resets to: the blended range default, clamped (IC-R4). At the rest yaw
/// no range matches, so the default is the unit's own (0, 0 from the rest pose); `lim` is `interior_cam::limits` (yaw right positive).
pub fn reset_target(lim: (f64, f64, f64, f64)) -> (f64, f64) {
    let mut b = Blend { up: lim.3, down: lim.2, default_pitch: 0.0, default_yaw: 0.0, shift: [0.0; 3] };
    let l = Limits { left: -lim.0, right: -lim.1, up: lim.3, down: lim.2, h: 0.0, v: 0.0 };
    clamp_default(&mut b, &l, false);
    let (spec_yaw, pitch) = reset_look(&b);
    (-spec_yaw, pitch)
}

struct State {
    on: bool,
    /// Added to the mouse look so that the sum is the wanted offset (yaw right, pitch up).
    base: (f64, f64),
    pending: Option<usize>,
    ac: AutoCenter,
    delay: f64,
    last: (f64, f64),
    /// Scripted check presets (OTS_CAM_PRESETS = `seconds:index,...`), time, index.
    script: Vec<(f64, usize)>,
    clock: f64,
    /// Previous frame was in the cab (a switch into it resets the look, R23).
    was_in: bool,
}

static STATE: Mutex<State> = Mutex::new(State { on: true, base: (0.0, 0.0), pending: None, ac: AutoCenter { timer: 0.0 }, delay: AUTO_CENTER_DELAY, last: (0.0, 0.0), script: Vec::new(), clock: 0.0, was_in: false });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `--cam-rules` is on: keys and the per-frame look step act. `OTS_CAM_PRESETS` (`seconds:index`, comma separated, index
/// 0..5) presses presets by script for check pictures.
pub fn enable() {
    let mut s = state();
    s.on = true;
    if let Ok(t) = std::env::var("OTS_CAM_PRESETS") {
        s.script = t.split(',').filter_map(|i| i.split_once(':')).filter_map(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?))).collect();
    }
}

/// A key event: the first preset key pressed picks the preset (the spec checks the inputs in order).
pub fn key(code: KeyCode, down: bool) {
    let mut s = state();
    if s.on && down && let Some(i) = PRESET_KEYS.iter().position(|k| *k == code) {
        s.pending = Some(i);
    }
}

fn clamp_to(t: (f64, f64), lim: (f64, f64, f64, f64)) -> (f64, f64) {
    (t.0.clamp(lim.0, lim.1), t.1.clamp(lim.2, lim.3))
}

/// One frame in the cab: returns the offset (yaw right, pitch up, degrees) to add to the mouse look. `cur` is the mouse
/// look, `lim` the view-edge limits (interior_cam::limits), `stick` the look stick is deflected, `speed` the signed speed.
/// Outside the cab (`interior` false) the offset is dropped, like the mouse look.
pub fn look(interior: bool, cur: (f64, f64), lim: (f64, f64, f64, f64), stick: bool, reverse: bool, speed: f64, dt: f64) -> (f64, f64) {
    let mut s = state();
    if !s.on {
        return (0.0, 0.0);
    }
    s.clock += dt;
    let clock = s.clock;
    while let Some(&(at, i)) = s.script.first() {
        if at > clock {
            break;
        }
        s.script.remove(0);
        s.pending = Some(i);
    }
    let entered = interior && !s.was_in;
    s.was_in = interior;
    if !interior {
        s.base = (0.0, 0.0);
        return (0.0, 0.0);
    }
    let moved = cur != s.last;
    s.last = cur;
    let wanted = if entered {
        Some(reset_target(lim)) // cameras-mirrors-complete R23, K5: a switch into cam1 puts the look back at the range default
    } else if let Some(i) = s.pending.take() {
        preset_target(i).map(|t| clamp_to(t, lim)) // IC-L7: clamped to the same view-edge ranges
    } else {
        let delay = s.delay;
        s.ac.frame(true, delay, moved || stick, reverse, speed, dt).then(|| clamp_to((0.0, 0.0), lim)) // AC-3, target = default
    };
    if let Some(t) = wanted {
        s.base = (t.0 - cur.0, t.1 - cur.1);
    }
    s.base
}

#[cfg(test)]
mod look_tests {
    use super::*;
    static T: Mutex<()> = Mutex::new(());
    const LIM: (f64, f64, f64, f64) = (-120.0, 120.0, -30.0, 30.0);

    #[test]
    // IC-L7 correction table: lookpos2 -40 quaternion yaw = 40 deg right in our convention, lookpos5 +70 = 70 left
    fn preset_table() {
        let _t = T.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(preset_target(0), Some((0.0, 0.0)));
        assert_eq!(preset_target(1), Some((40.0, 0.0)));
        assert_eq!(preset_target(4), Some((-70.0, 0.0)));
        assert_eq!(preset_target(6), None);
    }

    #[test]
    // IC-L7: a preset puts the total look at its target whatever the mouse had done; leaving the cab drops it
    fn preset_sets_total_and_cab_exit_drops_it() {
        let _t = T.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = state();
        *s = State { on: true, base: (0.0, 0.0), pending: None, ac: AutoCenter::default(), delay: 0.0, last: (0.0, 0.0), script: Vec::new(), clock: 0.0, was_in: true };
        drop(s);
        key(KeyCode::Numpad9, true);
        let b = look(true, (10.0, 5.0), LIM, false, false, 0.0, 0.016);
        assert_eq!((10.0 + b.0, 5.0 + b.1), (40.0, 0.0));
        assert_eq!(look(true, (10.0, 5.0), LIM, false, false, 0.0, 0.016), b); // stands until the next one
        assert_eq!(look(false, (0.0, 0.0), LIM, false, false, 0.0, 0.016), (0.0, 0.0));
    }

    #[test]
    // R23, K5: entering the cab resets the look to the default whatever the mouse had done
    fn entering_the_cab_resets_the_look() {
        let _t = T.lock().unwrap_or_else(|e| e.into_inner());
        *state() = State { on: true, base: (0.0, 0.0), pending: None, ac: AutoCenter::default(), delay: 0.0, last: (0.0, 0.0), script: Vec::new(), clock: 0.0, was_in: false };
        let b = look(true, (40.0, 10.0), LIM, false, false, 0.0, 0.016);
        assert_eq!((40.0 + b.0, 10.0 + b.1), (0.0, 0.0));
        assert_eq!(reset_target((-120.0, 120.0, 5.0, 30.0)), (0.0, 5.0)); // IC-R4: default pitch pulled inside the limits
    }

    #[test]
    // IC-L7: the target is clamped to the view-edge limits
    fn preset_is_clamped() {
        let _t = T.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = state();
        s.on = true;
        s.delay = 0.0;
        drop(s);
        key(KeyCode::Numpad4, true);
        let b = look(true, (0.0, 0.0), (-50.0, 50.0, -30.0, 30.0), false, false, 0.0, 0.016);
        assert_eq!(b, (-50.0, 0.0));
    }

    #[test]
    // AC-1 to AC-3: delay 0 never fires; delay 2 s fires after the idle timer passes it at 2.0 m/s or more, a look move resets it
    fn auto_center() {
        let _t = T.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = state();
        *s = State { on: true, base: (0.0, 0.0), pending: None, ac: AutoCenter::default(), delay: 0.0, last: (-30.0, 0.0), script: Vec::new(), clock: 0.0, was_in: true };
        drop(s);
        assert_eq!(look(true, (-30.0, 0.0), LIM, false, false, 10.0, 5.0), (0.0, 0.0));
        state().delay = 2.0;
        assert_eq!(look(true, (-30.0, 0.0), LIM, false, false, 10.0, 1.0), (0.0, 0.0)); // 1 s
        assert_eq!(look(true, (-30.0, 0.0), LIM, false, false, 1.9, 1.5), (0.0, 0.0)); // too slow: reset
        assert_eq!(look(true, (-30.0, 0.0), LIM, false, false, 10.0, 1.5), (0.0, 0.0));
        assert_eq!(look(true, (-30.0, 0.0), LIM, false, false, 10.0, 1.0), (30.0, 0.0)); // 2.5 s > 2: fires, total 0
    }
}

/// Roll (degrees, `wts_render::Camera::roll` sign: top of the picture toward the viewer's right) of a camera whose rotation is
/// `q`, measured against the level up vector of its own view direction. With the horizon lock (HL-4) about half of the body's
/// roll stays; the picture carries it instead of dropping it (cameras-complete 4.7).
pub fn roll_of(q: Quat) -> f64 {
    let f = q * glam::Vec3::NEG_Z;
    let right = f.cross(glam::Vec3::Y).normalize_or_zero();
    if right == glam::Vec3::ZERO {
        return 0.0;
    }
    let level_up = right.cross(f);
    let up = q * glam::Vec3::Y;
    f64::from(up.dot(right).atan2(up.dot(level_up)).to_degrees())
}

#[cfg(test)]
mod roll_tests {
    use super::*;
    #[test]
    // HL-2: c(a) = L * 90 * (x - x^3), x = a / 90, so a 30 deg body roll with lock 0.5 loses 0.5 * 90 * (1/3 - 1/27) = 13.33 deg.
    fn level_has_no_roll_and_lock_leaves_the_remainder() {
        assert!(roll_of(Quat::from_rotation_y(1.0)).abs() < 1e-4);
        assert!(roll_of(Quat::from_rotation_x(0.4)).abs() < 1e-3);
        // Right side down (Rz negative about +Z toward the viewer's right) is positive roll.
        let body = Quat::from_rotation_z(-30f32.to_radians());
        assert!((roll_of(body) - 30.0).abs() < 1e-3, "{}", roll_of(body));
        let (_, _, kept) = cab_angles(body);
        assert!((kept - (30.0 - 13.333)).abs() < 0.1, "{kept}");
    }
}
