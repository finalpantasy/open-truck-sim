//! Tiny hand-made graphs for unit tests (test builds only).

use std::collections::HashMap;

use super::{GEdge, GItem, GNode, GpsGraph, NONE, ikind};

/// `nodes`: (position, node flags); `roads`: (uid, first node, second node), the first node lists the road forward;
/// `edges`: (from state, to state, road index, cost), in any order.
pub fn toy(nodes: &[([f64; 3], u32)], roads: &[(u64, u32, u32)], edges: &[(u32, u32, u32, f32)]) -> GpsGraph {
    let mut ns: Vec<GNode> = nodes
        .iter()
        .map(|&(pos, flags)| GNode { pos, uid: 0, vnode: u16::MAX, flags, fwd: 0, back: 0, rot: [1.0, 0.0, 0.0, 0.0] })
        .collect();
    let mut items = Vec::new();
    for &(uid, a, b) in roads {
        ns[a as usize].fwd = uid;
        ns[b as usize].back = uid;
        items.push(GItem { uid, kind: ikind::ROAD, raw: 0, node0: a, node1: b });
    }
    let mut es: Vec<GEdge> = edges
        .iter()
        .map(|&(from, to, item, cost)| GEdge {
            from,
            to,
            item,
            kind: 0,
            flags: 0,
            closed: 0,
            class: 0xff,
            country: 0,
            tc: 1.0,
            s: cost,
            l: cost,
            cost,
            t: cost,
            dist: f64::from(cost),
            time: f64::from(cost),
            ferry: false,
        })
        .collect();
    es.sort_by_key(|e| e.from);
    let states = ns.len() * 2;
    let mut first = vec![0u32; states + 1];
    for e in &es {
        first[e.from as usize + 1] += 1;
    }
    for k in 0..states {
        first[k + 1] += first[k];
    }
    let map_nodes = ns.len();
    let mut g = GpsGraph { nodes: ns, edges: es, first, items, node_by_uid: HashMap::new(), params: Default::default(), map_nodes, side_misses: 0, snap: Default::default(), exits: HashMap::new(), navs: HashMap::new(), sides: Vec::new(), company: Default::default() };
    g.snap = super::snap::Index::build(&g);
    let _ = NONE;
    g
}
