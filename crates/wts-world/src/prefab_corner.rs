//! Prefab corner pieces, the gores between a prefab and its roads (spec `roads-complete.md` R8 items 1 and 2, with the
//! 2026-12-11 placement correction RUN RD5-corner and `terrain-edges.md` 6.x item 2).
//!
//! The corner model's origin goes on the master node's first terrain point of the shown variant, with that point's own
//! y (prefab frame). The model's local -z lies on the master node's stored direction vector: yaw from dir x and z,
//! pitch = asin(dir.y), roll 0, so local x stays horizontal. Placement and the ground stand-in share this one transform.
//! The placement runs only when the corner has a non-empty terrain list for the shown variant; otherwise the master
//! outline stays (the caller keeps its own fallback). The corner's own nodes are not used and no chord test gates it.
//! R8.2: the corner variant's `coll*` pieces reach collision through the model want and `vis*`/`tran*` are drawn.
//! Open (reader): whether the drawn pieces take any extra offset beyond this transform (RQ-1211-RD5, not read).

use glam::{DQuat, DVec3};

/// Origin and turn of a corner in the prefab frame from the master node's first outline point and stored direction.
/// `None` when the direction has no length or is vertical (no yaw).
pub fn corner_origin(first: DVec3, dir: DVec3) -> Option<(DVec3, DQuat)> {
    let d = dir.try_normalize()?;
    if d.x.hypot(d.z) <= 1e-9 {
        return None;
    }
    // rotation_y(a) * rotation_x(p) takes (0, 0, -1) to (-sin a cos p, sin p, -cos a cos p).
    let yaw = (-d.x).atan2(-d.z);
    let pitch = d.y.clamp(-1.0, 1.0).asin();
    Some((first, DQuat::from_rotation_y(yaw) * DQuat::from_rotation_x(pitch)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minus_z_lies_on_the_direction() {
        for d in [DVec3::new(0.0, 0.0, -1.0), DVec3::new(0.6, 0.0, 0.8), DVec3::new(-0.3, 0.2, 0.5).normalize(), DVec3::new(1.0, -0.05, 0.0).normalize()] {
            let (o, q) = corner_origin(DVec3::new(7.0, 0.4, -1.0), d).unwrap();
            assert_eq!(o, DVec3::new(7.0, 0.4, -1.0), "origin keeps its own y");
            assert!((q * DVec3::NEG_Z - d).length() < 1e-12, "{d:?}");
            assert!((q * DVec3::X).y.abs() < 1e-12, "local x stays horizontal");
        }
    }

    #[test]
    fn flat_node_is_a_turn_about_up_only() {
        let (_, q) = corner_origin(DVec3::ZERO, DVec3::new(0.0, 0.0, 1.0)).unwrap();
        assert!((q * DVec3::Y - DVec3::Y).length() < 1e-12);
    }

    #[test]
    fn degenerate_direction_gives_none() {
        assert!(corner_origin(DVec3::ZERO, DVec3::ZERO).is_none());
        assert!(corner_origin(DVec3::ZERO, DVec3::Y).is_none());
    }
}
