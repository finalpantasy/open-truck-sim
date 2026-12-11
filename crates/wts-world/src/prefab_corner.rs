//! Prefab corner pieces, the gores between a prefab and its roads (spec `roads-complete.md` R8, items 1 and 2).
//!
//! R8.1 [data]: the corner model's origin goes on the first terrain-outline point of the node (outline of the prefab's
//! shown variant, prefab frame); its local -z runs along the outline toward the last point; it is turned about the
//! prefab's up only; model y 0 is prefab y 0, no lift. The corner's own nodes are not used (bridge corners have node 1
//! at the origin) and no chord-length test gates the placement.
//! R8.2 [data]: the corner variant's `coll*` pieces join the prefab's collision (the model's `coll` parts reach the
//! collision builder through the model want, `collide.rs`) and its `vis*`/`tran*` pieces are drawn; gores are never
//! filled from the outline or terrain.
//! Open: the 0.1 gore row (wheel height 29.63 at (-95937, 12855), RUN RD-5, measured 29.631) needs a game read of the
//! ground and is not unit-tested here.

use glam::{DQuat, DVec3};

/// Corner model origin and turn in the prefab frame from the first and last outline points (R8.1): origin at
/// (first.x, 0, first.z), a rotation about +Y that takes the model's -z onto the horizontal chord first to last. `None`
/// when the chord has no horizontal length (the caller keeps its own fallback).
pub fn corner_origin(first: DVec3, last: DVec3) -> Option<(DVec3, DQuat)> {
    let (dx, dz) = (last.x - first.x, last.z - first.z);
    if dx.hypot(dz) <= f64::EPSILON {
        return None;
    }
    // rotation_y(a) takes (0, 0, -1) to (-sin a, 0, -cos a).
    Some((DVec3::new(first.x, 0.0, first.z), DQuat::from_rotation_y((-dx).atan2(-dz))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minus_z_runs_along_the_outline_chord() {
        for (a, b) in [(DVec3::new(7.0, 3.0, -1.0), DVec3::new(11.29, 5.0, -1.0)), (DVec3::new(0.0, 0.0, 0.0), DVec3::new(-2.0, 1.0, -3.0)), (DVec3::new(1.0, 0.0, 1.0), DVec3::new(1.0, 0.0, 121.0))] {
            let (o, q) = corner_origin(a, b).unwrap();
            assert_eq!(o, DVec3::new(a.x, 0.0, a.z));
            let dir = q * DVec3::NEG_Z;
            let want = DVec3::new(b.x - a.x, 0.0, b.z - a.z).normalize();
            assert!((dir - want).length() < 1e-12, "{dir:?} vs {want:?}");
            assert!((q * DVec3::Y - DVec3::Y).length() < 1e-12);
        }
    }

    #[test]
    fn chord_length_never_gates_it() {
        assert!(corner_origin(DVec3::ZERO, DVec3::new(0.0, 5.0, 0.01)).is_some());
        assert!(corner_origin(DVec3::new(1.0, 2.0, 3.0), DVec3::new(1.0, 9.0, 3.0)).is_none());
    }
}
