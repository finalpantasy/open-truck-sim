//! The removal visit's extra tests (traffic-complete 10.2 steps 4 to 6, spec 27.45): the unseen timer, the draw model
//! that resets it, and the trailer far end. The keep test itself is `zones::Zone::keeps` (10.3).

/// A vehicle must have been unseen this long before the removal pass may take it (`remove_render_timer_min`, 10.2 step 4).
pub const UNSEEN_MIN: f32 = crate::params::REMOVE_RENDER_TIMER_MIN;
/// Every traffic model starts with this unseen time (10.2 step 4 [measured]); it then grows by 1.0 per second.
pub const UNSEEN_START: f32 = 1000.0;
/// A trailer's far end is tested too when it lies farther than this from the tractor's origin (10.2 step 6, 900 m^2).
pub const FAR_END_MIN: f64 = 30.0;

/// Main view: drawn over these bearings from the camera's forward (left negative), to this distance, meters
/// (10.2 step 4 [measured, C-P3-15, C-P3-16]: -40 to +36 deg, none past about 710 m). Occlusion is not modeled (stock drew 37 to
/// 44 % of the vehicles at 200 to 700 m, the rest hidden behind terrain and objects): ours counts every vehicle in the cone as drawn.
const MAIN_LEFT: f64 = -40.0;
const MAIN_RIGHT: f64 = 36.0;
const MAIN_RANGE: f64 = 710.0;
/// Left mirror: bearings -155 to -125 deg, to about 95 m (10.2 step 4 [measured]). The right mirror never reset unseen (C-P3-15b).
const MIRROR_FROM: f64 = -155.0;
const MIRROR_TO: f64 = -125.0;
const MIRROR_RANGE: f64 = 95.0;

/// Whether a draw callback would reset the unseen timer of a vehicle at `p`, seen from the camera at `cam` looking along `fwd`
/// (ground plane; right of forward is positive).
pub fn drawn(cam: [f64; 2], fwd: [f32; 2], p: [f64; 2]) -> bool {
    let (fx, fz) = (f64::from(fwd[0]), f64::from(fwd[1]));
    let len = fx.hypot(fz);
    if len < 1e-9 {
        return false;
    }
    let (fx, fz) = (fx / len, fz / len);
    let (rx, rz) = (p[0] - cam[0], p[1] - cam[1]);
    let d = rx.hypot(rz);
    if d < 1e-9 {
        return true;
    }
    // Right of forward on the ground: (-fz, fx) (forward -z gives +x).
    let bearing = (rx * -fz + rz * fx).atan2(rx * fx + rz * fz).to_degrees();
    (d <= MAIN_RANGE && (MAIN_LEFT..=MAIN_RIGHT).contains(&bearing)) || (d <= MIRROR_RANGE && (MIRROR_FROM..=MIRROR_TO).contains(&bearing))
}

/// 10.2 steps 4 to 7: removed only when unseen for `UNSEEN_MIN`, no zone keeps the origin, and no zone keeps the far end (when tested).
pub fn removable(unseen: f32, origin_kept: bool, far_end_kept: Option<bool>) -> bool {
    unseen >= UNSEEN_MIN && !origin_kept && far_end_kept != Some(true)
}

/// 10.2 step 6: the trailer's far end, `tail` meters behind the origin along the body, when that is more than 30 m away.
/// Ours carries no separate trailer bodies, so `tail` is the body's rear extent; shipped kinds stay under 30 m.
pub fn far_end(origin: [f64; 2], forward: [f32; 2], tail: f32) -> Option<[f64; 2]> {
    if f64::from(tail) <= FAR_END_MIN {
        return None;
    }
    let len = forward[0].hypot(forward[1]).max(1e-9);
    Some([origin[0] - f64::from(forward[0] / len * tail), origin[1] - f64::from(forward[1] / len * tail)])
}

#[cfg(test)]
mod tests {
    use super::*;

    // Camera at the origin looking along -z (forward [0,-1]); right is +x.
    const CAM: [f64; 2] = [0.0, 0.0];
    const FWD: [f32; 2] = [0.0, -1.0];

    #[test]
    fn the_main_view_draws_ahead_to_710_m_over_minus_40_to_plus_36_degrees_27_45() {
        // 10.2 step 4 [measured, C-P3-15/16]: drawn over -40 to +36 deg (left negative), none past about 710 m.
        assert!(drawn(CAM, FWD, [0.0, -300.0]), "straight ahead 300 m");
        assert!(drawn(CAM, FWD, [0.0, -700.0]), "ahead 700 m");
        assert!(!drawn(CAM, FWD, [0.0, -720.0]), "ahead 720 m: past the drawn range");
        let at = |deg: f64, d: f64| [d * deg.to_radians().sin(), -d * deg.to_radians().cos()];
        assert!(drawn(CAM, FWD, at(-38.0, 300.0)), "38 deg left");
        assert!(!drawn(CAM, FWD, at(-44.0, 300.0)), "44 deg left");
        assert!(drawn(CAM, FWD, at(34.0, 300.0)), "34 deg right");
        assert!(!drawn(CAM, FWD, at(38.0, 300.0)), "38 deg right: the right edge is +36");
    }

    #[test]
    fn behind_is_drawn_only_in_the_left_mirror_to_95_m_27_45() {
        // 10.2 step 4 [measured]: left mirror at bearings -125 to -155 deg, to about 95 m; side bearings 60 to 120 never drawn.
        let at = |deg: f64, d: f64| [d * deg.to_radians().sin(), -d * deg.to_radians().cos()];
        assert!(drawn(CAM, FWD, at(-140.0, 60.0)), "left mirror 60 m");
        assert!(!drawn(CAM, FWD, at(-140.0, 120.0)), "left mirror, past 95 m");
        assert!(!drawn(CAM, FWD, at(140.0, 60.0)), "right-behind: the right mirror never reset unseen (C-P3-15b)");
        assert!(!drawn(CAM, FWD, at(90.0, 60.0)), "side bearing 90 deg");
        assert!(!drawn(CAM, FWD, at(180.0, 60.0)), "dead astern");
    }

    #[test]
    fn a_vehicle_leaves_only_when_unseen_for_4_s_and_no_zone_keeps_it_27_45() {
        // 10.2 steps 4 to 7: unseen < 4 keeps; a kept origin keeps; a kept far end keeps; else removed.
        assert!(!removable(3.9, false, None), "unseen 3.9 s: kept");
        assert!(removable(4.0, false, None), "unseen 4.0 s, outside every zone");
        assert!(removable(UNSEEN_START, false, None), "never drawn: unseen 1000");
        assert!(!removable(10.0, true, None), "a zone keeps the origin");
        assert!(!removable(10.0, false, Some(true)), "a zone keeps the trailer far end");
        assert!(removable(10.0, false, Some(false)), "neither end is kept");
    }

    #[test]
    fn a_trailer_far_end_is_tested_only_past_30_m_from_the_origin_27_45() {
        assert_eq!(far_end([100.0, 100.0], [0.0, -1.0], 30.0), None, "exactly 30 m: not tested (900 m^2 is exclusive)");
        let p = far_end([100.0, 100.0], [0.0, -1.0], 40.0).unwrap();
        assert!((p[0] - 100.0).abs() < 1e-9 && (p[1] - 140.0).abs() < 1e-9, "40 m behind a vehicle facing -z: {p:?}");
    }
}
