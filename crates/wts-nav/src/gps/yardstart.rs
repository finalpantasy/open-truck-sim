//! Where a fresh job route starts (spec gps-complete 17.1, 17.4, the truck's graph location of 7.8).
//! The start is one location, not a search over lanes: nothing found means no route (17.1 step 5).
//! The snap is passed in as a closure (map nodes only, nearest by 3D distance, first wins a tie: 3.1,
//! [`super::snap::Index::nearest_item_map_node`]), so the rules here are testable without a graph.

/// Box half-size of the first snap (17.1 step 3c).
pub const SNAP_HALF: f64 = 200.0;
/// Box half-size after the marker case (17.1 step 4).
pub const SNAP_HALF_MARKER: f64 = 50.0;
/// Radius of the marker search (gps-complete 15.4, 17.1 step 4).
pub const MARKER_RADIUS: f64 = 250.0;

/// What the vehicle's map item and its surroundings say (17.1 steps 1-4).
#[derive(Debug, Clone, PartialEq)]
pub enum Under {
    /// Step 2: a company item; its company location of 3.3 (already the exit point or item position).
    Company { point: [f64; 3] },
    /// Step 3a: a prefab curve within 1.5 m in height and 3.2 m sideways; the curve end node is the start.
    /// The caller passes this only when that node is a GPS graph node (7.8), else `PrefabOff`. Both directions of
    /// the node start the search (17.4, [`start_states`]); do not add a fixed direction.
    PrefabCurve { node: u32 },
    /// Step 3b: a prefab with the truck off its curves (parking area). `flagged` are the prefab's map points with
    /// navigation flag 0x400, `both_sides` its map nodes with items on both sides.
    PrefabOff { flagged: Vec<[f64; 3]>, both_sides: Vec<[f64; 3]> },
    /// 7.8 step 3 road case: the end node on the truck's side of the road (17.4: a road beside the yard gives this, not the yard node).
    Road { node: u32 },
    /// Step 4: no item under the truck. `zone_company` is the company location when a company zone matched by name;
    /// `marker` is the nearest marker item within [`MARKER_RADIUS`].
    /// For any other item (model, building) pass `zone_company: None, marker: None`: the truck position as it is.
    NoItem { zone_company: Option<[f64; 3]>, marker: Option<[f64; 3]> },
}

fn d2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum()
}

/// First of the nearest points to `truck` (a strictly smaller distance replaces the best).
fn nearest(points: &[[f64; 3]], truck: [f64; 3]) -> Option<[f64; 3]> {
    let mut best: Option<(f64, [f64; 3])> = None;
    for &p in points {
        let d = d2(p, truck);
        if best.is_none_or(|b| d < b.0) {
            best = Some((d, p));
        }
    }
    best.map(|b| b.1)
}

/// The fallback position of 17.1 step 3b: the flagged point nearest the truck, else the both-sides map node
/// nearest the truck, else the truck position.
pub fn fallback_position(truck: [f64; 3], flagged: &[[f64; 3]], both_sides: &[[f64; 3]]) -> [f64; 3] {
    nearest(flagged, truck).or_else(|| nearest(both_sides, truck)).unwrap_or(truck)
}

/// The start states of a node (gps-complete 3.2 fresh search, 17.1 step 3c, 17.4): state = node * 2 + direction. A map node (index below
/// `map_nodes`) starts in both directions, in this push order; a prefab-internal node only in direction 0.
pub fn start_states(node: u32, map_nodes: usize) -> ([u32; 2], usize) {
    if (node as usize) < map_nodes {
        ([node * 2, node * 2 + 1], 2)
    } else {
        ([node * 2, 0], 1)
    }
}

/// The start node of a fresh search, or `None` (no route is made, 17.1 step 5). `snap(p, half)` is the map-node snap.
pub fn start_node(truck: [f64; 3], under: &Under, snap: impl Fn([f64; 3], f64) -> Option<u32>) -> Option<u32> {
    match under {
        Under::PrefabCurve { node } => Some(*node),
        Under::Road { node } => Some(*node),
        Under::Company { point } => snap(*point, SNAP_HALF),
        Under::PrefabOff { flagged, both_sides } => snap(fallback_position(truck, flagged, both_sides), SNAP_HALF),
        Under::NoItem { zone_company: Some(p), .. } => snap(*p, SNAP_HALF),
        Under::NoItem { marker: Some(m), .. } => snap(*m, SNAP_HALF_MARKER),
        Under::NoItem { .. } => snap(truck, SNAP_HALF),
    }
}

/// Which group of a prefab's navigation curves a kept curve belongs to (gps-complete 16.4): "with" when the dot product of the
/// curve's tangent at the closest point with the truck heading is at least 0, else "against". Returns (with, alignment = |dot|).
/// The speed does not pick the group. The final choice between the two bests (3.2 m / 5.0 m) is not implemented: the spec's
/// "not within 5.0 m of the against best" leaves open which distance it measures.
pub fn curve_group(tangent: [f64; 3], heading: [f64; 3]) -> (bool, f64) {
    let dot = tangent[0] * heading[0] + tangent[1] * heading[1] + tangent[2] * heading[2];
    (dot >= 0.0, dot.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line of map nodes at x = 0, 50, 100, ...: the snap takes the nearest inside the half-size box.
    fn snap(p: [f64; 3], half: f64) -> Option<u32> {
        let mut best: Option<(f64, u32)> = None;
        for n in 0..20u32 {
            let q = [n as f64 * 50.0, 0.0, 0.0];
            if (0..3).any(|k| (q[k] - p[k]).abs() > half) {
                continue;
            }
            let d = d2(q, p);
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, n));
            }
        }
        best.map(|b| b.1)
    }

    #[test]
    fn s17_1_step_3a_curve_end_node_is_the_start() {
        // gps-complete 17.1, 17.4
        assert_eq!(start_node([0.0; 3], &Under::PrefabCurve { node: 77 }, snap), Some(77));
    }

    #[test]
    fn s17_1_step_3b_fallback_prefers_flagged_point_nearest_the_truck() {
        // gps-complete 17.2, 17.3 (3b: exit nearest the truck, not the company item)
        // gps-complete 17.1, 17.4
        let truck = [510.0, 0.0, 0.0];
        let flagged = [[0.0, 0.0, 0.0], [600.0, 0.0, 0.0], [400.0, 0.0, 0.0]];
        let both = [[505.0, 0.0, 0.0]];
        assert_eq!(fallback_position(truck, &flagged, &both), [600.0, 0.0, 0.0]);
        assert_eq!(fallback_position(truck, &[], &both), [505.0, 0.0, 0.0]);
        assert_eq!(fallback_position(truck, &[], &[]), truck);
        // A tie goes to the first listed.
        assert_eq!(fallback_position([0.0; 3], &[[3.0, 0.0, 0.0], [-3.0, 0.0, 0.0]], &[]), [3.0, 0.0, 0.0]);
    }

    #[test]
    fn s17_1_step_3c_snap_uses_the_200_m_box() {
        // gps-complete 17.1, 17.4
        let under = Under::PrefabOff { flagged: vec![[130.0, 0.0, 0.0]], both_sides: vec![] };
        assert_eq!(start_node([0.0; 3], &under, snap), Some(3));
        // Out of the box: nothing found, no start (step 5).
        assert_eq!(start_node([0.0; 3], &Under::Company { point: [5_000.0, 0.0, 0.0] }, snap), None);
        assert_eq!(start_node([0.0; 3], &Under::Company { point: [-190.0, 0.0, 0.0] }, snap), Some(0));
        assert_eq!(start_node([0.0; 3], &Under::Company { point: [-210.0, 0.0, 0.0] }, snap), None);
    }

    #[test]
    fn s17_1_step_4_zone_then_marker_with_50_m_then_truck_position() {
        // gps-complete 15.4 (company zone and marker items for the 250 m box)
        // gps-complete 17.1, 17.4
        let zone = Under::NoItem { zone_company: Some([100.0, 0.0, 0.0]), marker: Some([900.0, 0.0, 0.0]) };
        assert_eq!(start_node([0.0; 3], &zone, snap), Some(2));
        // The marker case narrows the box to 50 m: a marker 40 m off a node finds it, 60 m off does not.
        let m = |x| Under::NoItem { zone_company: None, marker: Some([x, 0.0, 0.0]) };
        assert_eq!(start_node([0.0; 3], &m(-40.0), snap), Some(0));
        assert_eq!(start_node([0.0; 3], &m(-60.0), snap), None);
        // No zone, no marker: the truck position with the 200 m box.
        assert_eq!(start_node([180.0, 0.0, 0.0], &Under::NoItem { zone_company: None, marker: None }, snap), Some(4));
        let bare = Under::NoItem { zone_company: None, marker: None };
        assert_eq!(start_node([-190.0, 0.0, 0.0], &bare, snap), Some(0));
        assert_eq!(start_node([-210.0, 0.0, 0.0], &bare, snap), None);
    }

    #[test]
    fn s17_4_both_directions_are_start_states() {
        // gps-complete 17.4, 3.2
        assert_eq!(start_states(7, 100), ([14, 15], 2));
        assert_eq!(start_states(150, 100), ([300, 0], 1));
    }

    #[test]
    fn s17_4_road_under_the_truck_gives_the_road_end_node_not_the_yard_node() {
        // gps-complete 15.1 (item the truck stands on), 16.4 (road case)
        // gps-complete 17.4, 7.8 step 3 road case
        assert_eq!(start_node([0.0; 3], &Under::Road { node: 5 }, snap), Some(5));
    }

    #[test]
    fn s16_4_curve_group_is_the_sign_of_the_tangent_dot_heading() {
        // gps-complete 16.4
        assert_eq!(curve_group([0.0, 0.0, 1.0], [0.0, 0.0, 1.0]), (true, 1.0));
        assert_eq!(curve_group([0.0, 0.0, -1.0], [0.0, 0.0, 1.0]), (false, 1.0));
        // Perpendicular: dot 0 counts as "with" (>= 0), alignment 0.
        assert_eq!(curve_group([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]), (true, 0.0));
        let (w, a) = curve_group([0.6, 0.0, -0.8], [0.0, 0.0, 1.0]);
        assert!(!w && (a - 0.8).abs() < 1e-12);
    }
}
