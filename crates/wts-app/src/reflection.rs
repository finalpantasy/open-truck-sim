//! The reflection quality setting (`g_reflection`): 1 samples the game's static vehicle cube, 3 the live one.
//! Env `WTS_REFLECTION_QUALITY=1|3` (default 3; `ots parity` defaults to 1, the setting of the stock stills).
//! The renderer side is wts-render `cube.rs`; this reads the static cube from the game files.

use std::sync::Arc;

use wts_formats::vfs::Vfs;
use wts_render::Renderer;

/// The static cube of the game's own vehicle reflection (512 px, BC1 sRGB; spec vehicle-reflection-numbers.md section 5).
const STATIC_CUBE: &str = "material/environment/vehicle_static/vehicle_static.tobj";

/// Hands the renderer the static cube when quality 1 is set and it has none yet; a cube that will not load
/// puts the renderer back on quality 3.
pub(crate) fn ensure(renderer: &mut Renderer, vfs: &Vfs) {
    if !renderer.wants_static_cube() {
        return;
    }
    match vfs.cube(STATIC_CUBE) {
        Ok(c) => renderer.set_static_vehicle_cube(Arc::new(c)),
        Err(e) => {
            eprintln!("reflection: static cube {STATIC_CUBE}: {e:#}; quality 3");
            renderer.set_reflection_quality(3);
        }
    }
}

/// The truck the live cube was measured on (spec vehicle-reflection.md 1.2, 7.1): the default W900.
const MEASURED_TRUCK: &str = "kenworth.w900";
/// The cube centre in that truck's model frame, metres (x right, y up, -z forward): measured at (0, 3.50, +4.19).
const MEASURED_CENTRE: glam::Vec3 = glam::Vec3::new(0.0, 3.50, 4.19);

/// Where the cube sits in `truck`'s frame. Only the measured truck has an offset read from stock; for every other truck its origin
/// is unread (spec 7.1), so there is no reflection and nothing in its place.
pub(crate) fn cube_centre(truck: &str) -> Option<glam::Vec3> {
    (truck == MEASURED_TRUCK).then_some(MEASURED_CENTRE)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_measured_truck_has_a_cube_centre() {
        assert_eq!(super::cube_centre("kenworth.w900"), Some(glam::Vec3::new(0.0, 3.5, 4.19)));
        assert_eq!(super::cube_centre("volvo.vnl"), None);
    }
}
