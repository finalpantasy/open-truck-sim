//! Gas stations: the `FuelPump` items of the map.
//!
//! Source (public): the SCS map format as read by the `rw-scsmap` crate (item type 0x23, "fuel pump":
//! its own node, the prefab it stands in and the pump nodes). Positions come from the sector's
//! node table.

use std::collections::HashMap;

use wts_formats::map::{ItemData, Sector};

#[derive(Clone, Debug, PartialEq)]
pub struct FuelStation {
    pub item_uid: u64,
    pub prefab_uid: u64,
    /// World position of the item's own node, metres.
    pub position: [f64; 3],
    /// World positions of the pump nodes.
    pub pumps: Vec<[f64; 3]>,
}

/// Every fuel pump item of one sector whose node is in the sector's node table.
pub fn stations_in(sector: &Sector) -> Vec<FuelStation> {
    let pos: HashMap<u64, [f64; 3]> = sector.nodes.iter().map(|n| (n.uid, [n.position[0].to_f64(), n.position[1].to_f64(), n.position[2].to_f64()])).collect();
    sector
        .items
        .iter()
        .filter_map(|it| {
            let ItemData::FuelPump(p) = &it.data else { return None };
            let position = *pos.get(&p.node_uid)?;
            Some(FuelStation { item_uid: it.header.uid, prefab_uid: p.prefab_uid, position, pumps: p.node_uids.iter().filter_map(|u| pos.get(u).copied()).collect() })
        })
        .collect()
}

/// The nearest station to `at` within `radius` metres (horizontal distance).
pub fn nearest(stations: &[FuelStation], at: [f64; 3], radius: f64) -> Option<&FuelStation> {
    let d = |s: &FuelStation| (s.position[0] - at[0]).hypot(s.position[2] - at[2]);
    stations.iter().filter(|s| d(s) <= radius).min_by(|a, b| d(a).total_cmp(&d(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(x: f64, z: f64) -> FuelStation {
        FuelStation { item_uid: 1, prefab_uid: 2, position: [x, 0.0, z], pumps: vec![] }
    }

    #[test]
    fn nearest_station_inside_the_radius() {
        let s = [st(0.0, 0.0), st(100.0, 0.0), st(30.0, 40.0)];
        assert_eq!(nearest(&s, [28.0, 5.0, 38.0], 20.0).map(|x| x.position[0]), Some(30.0));
        assert!(nearest(&s, [500.0, 0.0, 500.0], 20.0).is_none());
    }
}

/// The activation box of a service, gas, garage, parking, weigh or dealer item (rules-complete.md R5-1): the same extent for every
/// one, in the item node's local frame (metres, about 3.3 x 2.3 x 3.4).
pub const ACTIVATION_MIN: [f32; 3] = [-1.687, 0.029, -1.685];
pub const ACTIVATION_MAX: [f32; 3] = [1.648, 2.302, 1.699];

/// Whether a point (the player vehicle's reference point, height at the middle of its box), given in the item node's local frame,
/// is inside the activation box (R5-1).
/// rules-complete.md F1 trigger-item area setup and F2 per-frame box test (R5-1).
pub fn in_activation_box(local: [f32; 3]) -> bool {
    (0..3).all(|i| local[i] >= ACTIVATION_MIN[i] && local[i] <= ACTIVATION_MAX[i])
}

/// A world point to the item node's local frame: translate by the node position, then apply the inverse (conjugate) of the node
/// quaternion `[w, x, y, z]`, the exact inverse of `rw_scsmap::kdop::rotate` (scale 1).
pub fn to_node_local(world: [f64; 3], node: [f64; 3], rotation: [f32; 4]) -> [f32; 3] {
    let d = [world[0] - node[0], world[1] - node[1], world[2] - node[2]];
    let [w, x, y, z] = rotation.map(f64::from);
    let (axis, w) = ([-x, -y, -z], w);
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross(axis, d).map(|c| 2.0 * c);
    let u = cross(axis, t);
    [0, 1, 2].map(|i| (d[i] + w * t[i] + u[i]) as f32)
}

#[cfg(test)]
mod activation_tests {
    use super::*;

    #[test]
    fn r5_1_box_is_3_3_by_2_3_by_3_4_metres() {
        let size = [0, 1, 2].map(|i| ACTIVATION_MAX[i] - ACTIVATION_MIN[i]);
        assert!((size[0] - 3.335).abs() < 1e-3 && (size[1] - 2.273).abs() < 1e-3 && (size[2] - 3.384).abs() < 1e-3);
    }

    #[test]
    fn r5_1_box_edges() {
        assert!(in_activation_box([0.0, 1.0, 0.0]));
        assert!(in_activation_box([1.648, 2.302, 1.699]) && in_activation_box([-1.687, 0.029, -1.685]));
        assert!(!in_activation_box([1.7, 1.0, 0.0]) && !in_activation_box([0.0, 0.0, 0.0]) && !in_activation_box([0.0, 1.0, -1.7]));
        // the box is not centered on the node: x reaches further to the left than to the right
        assert!(in_activation_box([-1.68, 1.0, 0.0]) && !in_activation_box([1.66, 1.0, 0.0]));
    }

    #[test]
    fn r5_1_local_frame_at_zero_yaw_is_a_translation() {
        assert_eq!(to_node_local([10.0, 5.0, 20.0], [9.0, 4.0, 18.0], [1.0, 0.0, 0.0, 0.0]), [1.0, 1.0, 2.0]);
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;

    #[test]
    fn r5_1_local_frame_round_trips_through_the_map_rotation_at_90_degrees() {
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let q = [h, 0.0, h, 0.0]; // 90 degrees about the vertical axis
        let node = [100.0, 3.0, -50.0];
        for local in [[1.0f32, 1.0, 0.5], [-1.6, 2.0, 1.6], [0.0, 0.0, 0.0]] {
            let r = rw_scsmap::kdop::rotate(q, local.map(f64::from));
            let world = [node[0] + r[0], node[1] + r[1], node[2] + r[2]];
            let back = to_node_local(world, node, q);
            for i in 0..3 {
                assert!((back[i] - local[i]).abs() < 1e-5, "{local:?} -> {back:?}");
            }
        }
    }
}
