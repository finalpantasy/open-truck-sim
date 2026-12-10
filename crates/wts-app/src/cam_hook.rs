//! Camera rules hook behind `--cam-rules`: the horizon lock of the cab view (cameras-complete HL-1 to HL-4, default
//! `g_camera_horizon_lock` 0.5, section 4.7 [code]). The camera takes the truck's rotation times the correction C, so
//! about half of the body's pitch and roll is cancelled. The camera has no roll yet: only the yaw and pitch of the
//! corrected forward direction reach the picture. Not wired: physical head movement (IC-H, RUN CAM-K3b), auto-center
//! (default delay 0 = off, AC-1), look presets (RUN CAM-K5); the view-edge clamp (IC-L4) already stands in controls.rs.
use crate::cam_look::horizon_correction;
use glam::Quat;

/// Stock default of `g_camera_horizon_lock` (cameras-complete 4.7).
pub const HORIZON_LOCK: f64 = 0.5;

/// The truck's rotation with the horizon-lock correction applied (HL-4 with the physical head rotation off).
pub fn locked(rot: Quat, lock: f64) -> Quat {
    let c = horizon_correction([f64::from(rot.w), f64::from(rot.x), f64::from(rot.y), f64::from(rot.z)], lock);
    rot * Quat::from_xyzw(c[1] as f32, c[2] as f32, c[3] as f32, c[0] as f32).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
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
