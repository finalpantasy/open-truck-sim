//! G12 hook: the metering centre weight `c` (render-frame spec G12), set once a frame from the sun and the camera.
//! `E` (second environment weight) is an open stub of 0 (G12b).

use wts_render::meter::centre_c;

/// `c` for this frame: cab camera by the sun elevation (radians, `None` = fixed day frame), 0 otherwise.
pub fn frame(sun_elevation: Option<f32>, in_cab: bool, set: impl FnOnce(f32)) {
    wts_trace::span!("meter centre c");
    set(centre_c(sun_elevation.unwrap_or(1.0), in_cab, 0.0));
}

#[cfg(test)]
mod tests {
    use super::frame;

    #[test]
    fn g12_the_hook_sets_c_each_frame_from_view_and_sun() {
        let mut got = Vec::new();
        for (el, cab) in [(-8.0f32, true), (-5.0, true), (-2.0, true), (-8.0, false), (-5.0, false)] {
            frame(Some(el.to_radians()), cab, |c| got.push(c));
        }
        frame(None, true, |c| got.push(c));
        assert_eq!(got.len(), 6, "set once per call");
        assert!((got[0] - 1.0).abs() < 1e-6 && (got[1] - 0.5).abs() < 1e-4 && got[2].abs() < 1e-6);
        assert_eq!(&got[3..], &[0.0, 0.0, 0.0]);
    }
}
