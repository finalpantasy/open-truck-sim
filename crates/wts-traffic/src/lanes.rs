//! Each road lane's index `k` among the lanes going its way and their count `N`
//! (spec `traffic.md` 5.2: k = 1 is the inner lane next to the center line).
//!
//! The graph numbers road lanes from the center line (`Edge::lane`, 0
//! innermost) but does not store N, so it is counted here once: the lanes of
//! one road item whose directions agree go the same way.

use wts_nav::{Graph, eflag, kind};

/// `(k, n)` per edge, 1-based; `(1, 1)` for anything that is not a road lane. OPEN RT-NIBBLE-FEED: the stock lane word of a prefab curve carries
/// its own index nibble (27.86 item 3, from the .ppd node lane slots), which the lane graph does not yet hold; until it does, `(1, 1)` is a filler,
/// not a read value, and a road-only check must not rely on it (lane_wire `item_lane_nibbles` walks back to a road lane for that reason).
pub fn lane_slots(g: &Graph) -> Vec<(u8, u8)> {
    let mut out = vec![(1u8, 1u8); g.edges.len()];
    let dir = |e: u32| {
        let p = g.local_points(e);
        let (a, b) = (p[0], p[p.len() - 1]);
        let d = [b[0] - a[0], b[2] - a[2]];
        let l = d[0].hypot(d[1]).max(1e-6);
        [d[0] / l, d[1] / l]
    };
    let road = |i: usize| {
        let e = &g.edges[i];
        e.kind == kind::ROAD && e.flags & eflag::NOT_ROAD_LANE == 0 && e.point_count >= 2
    };
    // Edges of one road item: grouped by item (the build keeps them in sector order,
    // so sort an index list).
    let mut order: Vec<u32> = (0..g.edges.len() as u32).filter(|&i| road(i as usize)).collect();
    order.sort_by_key(|&i| g.edges[i as usize].item);
    for group in order.chunk_by(|a, b| g.edges[*a as usize].item == g.edges[*b as usize].item) {
        let reference = dir(group[0]);
        let same = |e: u32| {
            let d = dir(e);
            d[0] * reference[0] + d[1] * reference[1] >= 0.0
        };
        let fwd = group.iter().filter(|&&e| same(e)).count();
        let back = group.len() - fwd;
        for &e in group {
            let n = if same(e) { fwd } else { back };
            let k = (g.edges[e as usize].lane.max(0) as usize + 1).min(n.max(1));
            out[e as usize] = (k.min(255) as u8, n.clamp(1, 255) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_nav::{Edge, SectorInfo};

    fn edge(first_point: u32, item: u32, lane: i16) -> Edge {
        Edge { first_point, succ_start: 0, length: 100.0, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count: 0, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] }
    }

    #[test]
    fn counts_lanes_per_direction_of_one_road() {
        // Road 7: two lanes east, one lane west; road 9: one lane east.
        let points = vec![[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [0.0, 0.0, 4.0], [100.0, 0.0, 4.0], [100.0, 0.0, -4.0], [0.0, 0.0, -4.0], [0.0, 0.0, 50.0], [100.0, 0.0, 50.0]];
        let edges = vec![edge(0, 7, 0), edge(2, 7, 1), edge(4, 7, 0), edge(6, 9, 0)];
        let g = Graph { sectors: vec![SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 4, point_start: 0, point_count: 8 }].into(), points: points.into(), edges: edges.into(), ..Graph::default() };
        assert_eq!(lane_slots(&g), vec![(1, 2), (2, 2), (1, 1), (1, 1)]);
    }
}
