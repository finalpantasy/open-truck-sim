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

    /// [`Self::query`], over map nodes only when `map_only` (7.8 step 3 "nearest graph node").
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
