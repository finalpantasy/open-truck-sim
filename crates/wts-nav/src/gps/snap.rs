//! Endpoint snap (spec `gps-complete.md` 3.1).
//!
//! A box of half-size `half` around P (200.125 m for an item end, 50 m for a bare position, 9,999 m for a
//! map pin); only kept road and prefab items (hidden and secret ones are not in the graph) whose "closed
//! to" class does not include the vehicle; the navigation node with the smallest squared 3D distance
//! wins, strictly, so on a tie the first item visited keeps it. Items are visited in item order (roads,
//! then prefabs, in map file order).

use std::collections::HashMap;

use super::graph::{FWD, closed_mask};
use super::{GpsGraph, NONE, ikind};

/// Box half-sizes of 3.1.
pub const ITEM_END: f64 = 200.125;
pub const BARE: f64 = 50.0;
pub const PIN: f64 = 9_999.0;

const CELL: f64 = 128.0;

/// Grid of (node, item) pairs by cell.
#[derive(Default)]
pub struct Index {
    cells: HashMap<(i32, i32), Vec<(u32, u32)>>,
    /// "Closed to" mask per item (its first node, on the item's side).
    closed: Vec<u8>,
    /// Navigation nodes of each item (`item_nodes[item_first[i]..item_first[i + 1]]`), and item index by uid.
    item_first: Vec<u32>,
    item_nodes: Vec<u32>,
    by_uid: HashMap<u64, u32>,
    /// Axis-aligned bounds of each item (its nodes, a road's curve, a prefab's curves) and the items by cell.
    bounds: Vec<([f64; 3], [f64; 3])>,
    item_cells: HashMap<(i32, i32), Vec<u32>>,
}

fn cell(x: f64) -> i32 {
    (x / CELL).floor() as i32
}

impl Index {
    pub fn build(g: &GpsGraph) -> Index {
        let mut closed = vec![0u8; g.items.len()];
        let mut seen: Vec<u32> = vec![NONE; g.nodes.len()];
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        // Nodes of each item, from its edges (roads: both ends; prefabs: map nodes and vnodes).
        let mut by_item: Vec<Vec<u32>> = vec![Vec::new(); g.items.len()];
        for e in &g.edges {
            if e.item == NONE || g.items[e.item as usize].kind == ikind::FERRY {
                continue;
            }
            let list = &mut by_item[e.item as usize];
            for n in [GpsGraph::node_of(e.from), GpsGraph::node_of(e.to)] {
                if seen[n as usize] != e.item {
                    seen[n as usize] = e.item;
                    if !list.contains(&n) {
                        list.push(n);
                    }
                }
            }
        }
        for (i, it) in g.items.iter().enumerate() {
            if it.kind == ikind::FERRY {
                continue;
            }
            if let Some(n0) = g.nodes.get(it.node0 as usize) {
                let side = if n0.fwd == it.uid { FWD } else if n0.back == it.uid { 1 } else { FWD };
                closed[i] = closed_mask(n0.flags, side);
            }
            for &n in &by_item[i] {
                pairs.push((n, i as u32));
            }
        }
        // `pairs` is grouped by item in item order.
        let mut item_first = vec![0u32; g.items.len() + 1];
        for &(_, i) in &pairs {
            item_first[i as usize + 1] += 1;
        }
        for k in 0..g.items.len() {
            item_first[k + 1] += item_first[k];
        }
        let item_nodes = pairs.iter().map(|p| p.0).collect();
        let mut by_uid = HashMap::with_capacity(g.items.len());
        for (i, it) in g.items.iter().enumerate() {
            by_uid.entry(it.uid).or_insert(i as u32);
        }
        let mut bounds: Vec<([f64; 3], [f64; 3])> = vec![([f64::MAX; 3], [f64::MIN; 3]); g.items.len()];
        let mut item_cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, it) in g.items.iter().enumerate() {
            if it.kind == ikind::FERRY {
                continue;
            }
            let mut b = ([f64::MAX; 3], [f64::MIN; 3]);
            let mut add = |p: [f64; 3]| {
                for k in 0..3 {
                    b.0[k] = b.0[k].min(p[k]);
                    b.1[k] = b.1[k].max(p[k]);
                }
            };
            let (s, e) = (item_first[i] as usize, item_first[i + 1] as usize);
            for &(n, _) in &pairs[s..e] {
                add(g.nodes[n as usize].pos);
            }
            if let Some(c) = g.road_curve(i as u32) {
                c.iter().for_each(|&p| add(p));
            }
            if let Some(cs) = g.navs.get(&it.uid) {
                for c in cs {
                    (0..=8).for_each(|k| add(c.at(f64::from(k) / 8.0).0));
                }
            }
            bounds[i] = b;
            if b.0[0] <= b.1[0] {
                for cx in cell(b.0[0])..=cell(b.1[0]) {
                    for cz in cell(b.0[2])..=cell(b.1[2]) {
                        item_cells.entry((cx, cz)).or_default().push(i as u32);
                    }
                }
            }
        }
        let mut cells: HashMap<(i32, i32), Vec<(u32, u32)>> = HashMap::new();
        for (n, i) in pairs {
            let p = g.nodes[n as usize].pos;
            cells.entry((cell(p[0]), cell(p[2]))).or_default().push((n, i));
        }
        Index { cells, closed, item_first, item_nodes, by_uid, bounds, item_cells }
    }

    pub fn bytes(&self) -> usize {
        self.cells.values().map(|v| v.capacity() * 8 + 32).sum::<usize>() + self.closed.len()
    }

    /// Item closed mask.
    pub fn closed(&self, item: u32) -> u8 {
        self.closed.get(item as usize).copied().unwrap_or(0)
    }

    /// Navigation nodes of an item (map nodes and prefab vnodes), in the order its edges list them.
    pub fn nodes_of(&self, item: u32) -> &[u32] {
        match (self.item_first.get(item as usize), self.item_first.get(item as usize + 1)) {
            (Some(&a), Some(&b)) => &self.item_nodes[a as usize..b as usize],
            _ => &[],
        }
    }

    pub fn item_by_uid(&self, uid: u64) -> Option<u32> {
        self.by_uid.get(&uid).copied()
    }

    /// 7.8 step 3 "nearest graph node": the map nodes of the items whose bounds meet the box of half-size `half` around
    /// `p`, skipping items closed to `vehicle`; the smallest squared 3D distance, a strictly smaller one replacing the
    /// best, so the first of equals wins (items in item order, each item's nodes in its edge order).
    pub fn nearest_item_map_node(&self, g: &GpsGraph, p: [f64; 3], half: f64, vehicle: u8) -> Option<u32> {
        let mut items: Vec<u32> = Vec::new();
        for cx in cell(p[0] - half)..=cell(p[0] + half) {
            for cz in cell(p[2] - half)..=cell(p[2] + half) {
                if let Some(l) = self.item_cells.get(&(cx, cz)) {
                    items.extend(l.iter().copied());
                }
            }
        }
        items.sort_unstable();
        items.dedup();
        let mut best: Option<(f64, u32)> = None;
        for i in items {
            let (lo, hi) = self.bounds[i as usize];
            if (0..3).any(|k| hi[k] < p[k] - half || lo[k] > p[k] + half) || self.closed(i) & (1 << vehicle) != 0 {
                continue;
            }
            for &n in self.nodes_of(i).iter().filter(|&&n| (n as usize) < g.map_nodes) {
                let q = g.nodes[n as usize].pos;
                let d = (0..3).map(|k| (q[k] - p[k]) * (q[k] - p[k])).sum::<f64>();
                if best.is_none_or(|b| d < b.0) {
                    best = Some((d, n));
                }
            }
        }
        best.map(|b| b.1)
    }

    pub fn query(&self, g: &GpsGraph, p: [f64; 3], half: f64, vehicle: u8) -> Option<(u32, u32)> {
        self.query_by(g, p, half, vehicle, false)
    }

    /// The snap of gps-complete 3.1: the vnode with the smallest squared 3D distance in the box, a strictly smaller one winning; over map nodes only when `map_only` (7.8 step 3 "nearest graph node").
    pub fn query_by(&self, g: &GpsGraph, p: [f64; 3], half: f64, vehicle: u8, map_only: bool) -> Option<(u32, u32)> {
        let mut cand: Vec<(u32, u32)> = Vec::new();
        for cx in cell(p[0] - half)..=cell(p[0] + half) {
            for cz in cell(p[2] - half)..=cell(p[2] + half) {
                let Some(list) = self.cells.get(&(cx, cz)) else { continue };
                for &(n, i) in list {
                    if map_only && n as usize >= g.map_nodes {
                        continue;
                    }
                    let q = g.nodes[n as usize].pos;
                    if (q[0] - p[0]).abs() <= half && (q[1] - p[1]).abs() <= half && (q[2] - p[2]).abs() <= half && self.closed(i) & (1 << vehicle) == 0 {
                        cand.push((i, n));
                    }
                }
            }
        }
        // Visit order: item order, then the item's node order (stable).
        cand.sort_by_key(|&(i, _)| i);
        let mut best: Option<(f64, u32, u32)> = None;
        for (i, n) in cand {
            let q = g.nodes[n as usize].pos;
            let d = (0..3).map(|k| (q[k] - p[k]) * (q[k] - p[k])).sum::<f64>();
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, n, i));
            }
        }
        best.map(|(_, n, i)| (n, i))
    }
}

#[cfg(test)]
mod snap_tests {
    use super::super::toy::toy;
    use super::*;

    fn two_roads(flags0: u32) -> GpsGraph {
        // Road 1 ends at (0,0,0) and (100,0,0); road 2 ends at (10,0,30) and (200,0,0).
        let n = |x: f64, y: f64, z: f64, f: u32| ([x, y, z], f);
        toy(&[n(0.0, 0.0, 0.0, flags0), n(100.0, 0.0, 0.0, 0), n(10.0, 0.0, 30.0, 0), n(200.0, 0.0, 0.0, 0)], &[(1, 0, 1), (2, 2, 3)], &[(0, 2, 0, 100.0), (4, 6, 1, 190.0)])
    }

    #[test]
    fn s3_1_snap_takes_the_nearest_vnode_by_3d_distance() {
        // gps-complete 3.1: smallest squared 3D distance; node 2 at (10,0,30) beats node 0 at 5 m horizontal but 40 m up.
        let g = two_roads(0);
        assert_eq!(g.snap([10.0, 0.0, 28.0], ITEM_END, 0), Some((2, 1)));
        assert_eq!(g.snap([1.0, 0.0, 1.0], ITEM_END, 0), Some((0, 0)));
        let high = g.snap([5.0, 40.0, 3.0], ITEM_END, 0).unwrap();
        assert_eq!(high.0, 0, "3D: y counts");
    }

    #[test]
    fn s3_1_snap_box_sizes_and_empty_result() {
        // gps-complete 3 (ends: snap boxes)
        // 200.125 m for an item end, 50 m for a bare position, 9,999 m for a pin; nothing in the box gives None.
        let g = two_roads(0);
        let p = [0.0, 0.0, -100.0];
        assert!(g.snap(p, BARE, 0).is_none());
        assert!(g.snap(p, ITEM_END, 0).is_some());
        assert!(g.snap([5000.0, 0.0, 5000.0], ITEM_END, 0).is_none());
        assert!(g.snap([5000.0, 0.0, 5000.0], PIN, 0).is_some());
        assert_eq!((ITEM_END, BARE, PIN), (200.125, 50.0, 9_999.0));
    }

    #[test]
    fn s3_1_snap_skips_items_closed_to_the_vehicle_and_ties_keep_the_first_item() {
        // Closed-to bits 5-7 of node 0 (forward item): road 1 closed to trucks (class 0) is skipped for trucks only.
        let g = two_roads(1 << 5);
        assert_eq!(g.snap([1.0, 0.0, 1.0], ITEM_END, 0).unwrap().1, 1, "truck falls to road 2");
        assert_eq!(g.snap([1.0, 0.0, 1.0], ITEM_END, 1).unwrap().1, 0, "bus may use road 1");
        // Tie: two nodes the same distance away; the first item visited keeps it.
        let n = |x: f64| ([x, 0.0, 0.0], 0u32);
        let t = toy(&[n(-10.0), n(-90.0), n(10.0), n(90.0)], &[(1, 0, 1), (2, 2, 3)], &[(0, 2, 0, 80.0), (4, 6, 1, 80.0)]);
        assert_eq!(t.snap([0.0, 0.0, 0.0], ITEM_END, 0), Some((0, 0)));
    }
}
