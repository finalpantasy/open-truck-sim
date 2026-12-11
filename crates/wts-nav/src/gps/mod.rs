//! Stock GPS route graph: build, snap, edge cost, A* search and the offer flood.
//!
//! Implements spec `gps-complete.md` (COMPLETE, 2026-12-08) sections 2, 3.1, 4, 5, 8.1 and 9, with the
//! cost formula of `route-advisor.md` 2.1-2.3 / 13.1 and the prefab event rules of 12.3.
//!
//! - Nodes: map nodes of kept items, prefab vnodes (nav nodes at curve ends), ferry nodes.
//! - States: 2 per node, `state = node * 2 + dir`; dir 0 leaves the node along its forward item, dir 1
//!   along its backward item. Vnodes and ferry nodes use dir 0.
//! - Edges are stored per state in neighbour visit order: the item's edges (a prefab's connections in
//!   nav-table order), ferry edges, then the U-turn.
//!
//! Formats come from public sources only (SCS modding wiki map and prefab descriptor pages, the
//! repository's `docs/formats`); the numbers are checked against stock runtime logs in the ignored
//! acceptance tests (`tests/gps_acceptance.rs`).

pub mod check;
pub mod company;
pub mod cost;
pub mod ferry;
pub mod graph;
pub mod length;
pub mod load;
pub mod mileage;
#[cfg(test)]
mod oracle16;
pub mod navcache;
pub mod place;
pub mod ppdnav;
pub mod search;
pub mod shown;
pub mod snap;
#[cfg(test)]
mod toy;
#[cfg(test)]
mod parity_sweep;
pub mod yardstart;

use std::collections::HashMap;

use anyhow::Result;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

pub use cost::flag;
pub use search::{GPath, SearchScratch};

pub const NONE: u32 = u32::MAX;

/// [`GEdge::kind`] values.
pub mod ekind {
    pub const ROAD: u8 = 0;
    pub const PREFAB: u8 = 1;
    pub const LAND_FERRY: u8 = 2;
    pub const FERRY: u8 = 3;
    pub const UTURN: u8 = 4;
}

/// [`GItem::kind`] values.
pub mod ikind {
    pub const ROAD: u8 = 0;
    pub const PREFAB: u8 = 1;
    pub const FERRY: u8 = 2;
}

/// Vehicle classes of the "closed to" masks (route-advisor 12.1).
pub mod vehicle {
    pub const TRUCK: u8 = 0;
    pub const BUS: u8 = 1;
    pub const CAR: u8 = 2;
}

/// One stored edge (spec 2.4).
#[derive(Debug, Clone, PartialEq)]
pub struct GEdge {
    /// State the edge leaves from.
    pub from: u32,
    /// State it arrives in.
    pub to: u32,
    /// Index into the items, [`NONE`] for a U-turn.
    pub item: u32,
    /// [`ekind`].
    pub kind: u8,
    /// [`flag`] bits.
    pub flags: u32,
    /// "Closed to" class mask (bit c = closed to vehicle class c).
    pub closed: u8,
    /// Speed class code ([`graph::class_code`]), 0xff unknown.
    pub class: u8,
    /// Country id the speed limit came from.
    pub country: u8,
    /// Time compression of the item.
    pub tc: f32,
    /// Stored length S (2.5).
    pub s: f32,
    /// Cost length L = max(S, chord).
    pub l: f32,
    /// Mode-0 cost.
    pub cost: f32,
    /// Driving time with the routing set (the logged "heuristic driving time").
    pub t: f32,
    /// Entry distance (8.1): tc × S, or km × 1000 on a ferry.
    pub dist: f64,
    /// Entry time (8.1).
    pub time: f64,
    /// A ferry ↔ ferry crossing.
    pub ferry: bool,
}

/// A graph node.
#[derive(Debug, Clone, PartialEq)]
pub struct GNode {
    pub pos: [f64; 3],
    /// Map node uid; for a vnode the prefab item uid.
    pub uid: u64,
    /// Nav index for a vnode, `u16::MAX` for a map node.
    pub vnode: u16,
    /// Map node flags (0 for a vnode).
    pub flags: u32,
    /// Forward and backward item uids of a map node.
    pub fwd: u64,
    pub back: u64,
    /// Map node rotation (scalar first), identity for a vnode.
    pub rot: [f32; 4],
}

/// A kept item.
#[derive(Debug, Clone, PartialEq)]
pub struct GItem {
    pub uid: u64,
    pub kind: u8,
    /// Index in the loader's road, prefab or ferry list.
    pub raw: u32,
    /// Road: first and second node. Prefab: the node stored first. Ferry: its node.
    pub node0: u32,
    pub node1: u32,
}

/// The GPS graph of one map, built once per load.
pub struct GpsGraph {
    pub nodes: Vec<GNode>,
    /// Edges sorted by `from`, stored order kept within a state.
    pub edges: Vec<GEdge>,
    /// `edges[first[s]..first[s + 1]]` leave state `s`.
    pub first: Vec<u32>,
    pub items: Vec<GItem>,
    pub node_by_uid: HashMap<(u64, u16), u32>,
    pub params: cost::Params,
    /// Nodes `0..map_nodes` are map nodes.
    pub map_nodes: usize,
    /// Item ends where the node listed the item on neither side (diagnostic).
    pub side_misses: usize,
    pub snap: snap::Index,
    /// Prefab exits (nav flag 0x400 map points) in world space, by prefab uid.
    pub exits: HashMap<u64, Vec<[f64; 3]>>,
    /// Navigation curves of each kept prefab in world space, by prefab uid (7.8 step 3).
    pub navs: HashMap<u64, Vec<GeoCurve>>,
    /// Per item (parallel to `items`): the lane sides of a road, `None` for other items (7.8 step 2c).
    pub sides: Vec<Option<RoadSides>>,
    /// The navcache company query (3.5 step 3, 9.3c).
    pub company: company::Index,
}

/// One navigation curve of a placed prefab: its end points and unit end directions in the world (the curve is the
/// Hermite curve of build.rs, tangents scaled by the chord) and its target navigation node.
#[derive(Debug, Clone, PartialEq)]
pub struct GeoCurve {
    pub p0: [f64; 3],
    pub p1: [f64; 3],
    pub d0: [f64; 3],
    pub d1: [f64; 3],
    /// Graph node of the curve's target navigation node (a vnode, or the map node the curve runs into), `NONE` if absent.
    pub target: u32,
}

impl GeoCurve {
    /// The curve point and unit tangent at `t` in 0..1.
    pub fn at(&self, t: f64) -> ([f64; 3], [f64; 3]) {
        let len = (0..3).map(|i| (self.p1[i] - self.p0[i]).powi(2)).sum::<f64>().sqrt();
        let m = |d: [f64; 3]| d.map(|v| v * len);
        let (p, tan) = crate::build::hermite(self.p0, m(self.d0), self.p1, m(self.d1), t);
        let l = (0..3).map(|i| tan[i] * tan[i]).sum::<f64>().sqrt().max(1e-12);
        (p, tan.map(|v| v / l))
    }
}

/// Lanes of a road item by travel direction (its look, route-advisor 1.3) and its traffic hand: `fwd_lanes` is the
/// side whose traffic runs first node to second (the right side in right-hand traffic, the left side in left-hand).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoadSides {
    pub left_hand: bool,
    pub fwd_lanes: bool,
    pub back_lanes: bool,
}

impl GpsGraph {
    /// Loads the map from the install and builds the graph.
    pub fn build(vfs: &Vfs, jobs: &Jobs) -> Result<GpsGraph> {
        graph::build(vfs, jobs)
    }

    /// Search states: 2 per node.
    pub fn states(&self) -> usize {
        self.nodes.len() * 2
    }

    pub fn node_of(state: u32) -> u32 {
        state >> 1
    }

    pub fn node_pos(&self, node: u32) -> [f64; 3] {
        self.nodes[node as usize].pos
    }

    /// (map node uid or prefab uid, vnode index or `u16::MAX`).
    pub fn node_uid(&self, node: u32) -> (u64, u16) {
        let n = &self.nodes[node as usize];
        (n.uid, n.vnode)
    }

    pub fn find_node(&self, uid: u64, vnode: u16) -> Option<u32> {
        self.node_by_uid.get(&(uid, vnode)).copied()
    }

    /// Edges leaving `state`, in neighbour visit order.
    pub fn edges_from(&self, state: u32) -> &[GEdge] {
        let s = state as usize;
        if s + 1 >= self.first.len() {
            return &[];
        }
        &self.edges[self.first[s] as usize..self.first[s + 1] as usize]
    }

    /// Index of the first edge of `state` in [`Self::edges`].
    pub fn edge_base(&self, state: u32) -> u32 {
        self.first[state as usize]
    }

    /// Spec 3.1: the nearest navigation node of a kept road or prefab item not closed to `vehicle`
    /// within a box of half-size `half` around `p`. Returns (node, item).
    pub fn snap(&self, p: [f64; 3], half: f64, vehicle: u8) -> Option<(u32, u32)> {
        self.snap.query(self, p, half, vehicle)
    }

    /// 7.8 step 3 "nearest graph node": the map node nearest `p` among the items meeting a box of half-size `half`,
    /// not closed to `vehicle`; a strictly smaller squared 3D distance replaces the best (the first of equals wins).
    pub fn nearest_map_node(&self, p: [f64; 3], half: f64, vehicle: u8) -> Option<u32> {
        self.snap.nearest_item_map_node(self, p, half, vehicle)
    }

    /// Index of the kept item with this uid.
    pub fn item_by_uid(&self, uid: u64) -> Option<u32> {
        self.snap.item_by_uid(uid)
    }

    /// Navigation nodes of an item (a prefab's vnodes and map nodes, a road's two ends).
    pub fn item_nodes(&self, item: u32) -> &[u32] {
        self.snap.nodes_of(item)
    }

    /// Bezier control points of a road item (2.5), with the refined handle length.
    pub fn road_curve(&self, item: u32) -> Option<[[f64; 3]; 4]> {
        let it = self.items.get(item as usize)?;
        if it.kind != ikind::ROAD {
            return None;
        }
        let (a, b) = (self.nodes.get(it.node0 as usize)?, self.nodes.get(it.node1 as usize)?);
        let (da, db) = (self.node_dir(it.node0), self.node_dir(it.node1));
        let (_, h) = length::refine(a.pos, da, b.pos, db);
        Some(length::controls(a.pos, da, b.pos, db, h))
    }

    /// Direction a map node faces: its rotation applied to -Z.
    pub fn node_dir(&self, node: u32) -> [f64; 3] {
        crate::build::qrot(crate::build::q64(self.nodes[node as usize].rot), crate::build::FORWARD)
    }

    pub fn item_uid(&self, item: u32) -> u64 {
        self.items.get(item as usize).map_or(0, |i| i.uid)
    }

    /// A* from `starts` to any of `targets` (states), spec 5.
    pub fn search(&self, starts: &[u32], targets: &[u32], scratch: &mut SearchScratch) -> Option<GPath> {
        search::astar(self, starts, targets, scratch)
    }

    /// [`Self::search`] with avoid pins: states closed to the search except as a start or target (gps-complete 3.2, 5).
    pub fn search_avoid(&self, starts: &[u32], targets: &[u32], avoid: &[u32], scratch: &mut SearchScratch) -> Option<GPath> {
        let marked = if self.search_starts_marked(starts) { starts } else { &[] };
        search::astar_marked(self, starts, marked, targets, avoid, scratch)
    }

    /// Whether a search from `starts` begins marked (route-advisor 10.3 `[code]`, read 2026-12-11): the truck class bit
    /// is tested against both node-side masks (bits 5-7 and 28-30) of the start map node, whatever the start direction;
    /// one flag for the whole search, so every start state is marked or none. A prefab-internal start (a vnode) reads one
    /// mask of its item's first node: bits 5-7 when that node's forward item is the start item, else bits 28-30
    /// (route-advisor 10.3, RQ-1211-MARKEDSTART-VNODE answered 2026-12-11 `[code]`).
    pub fn search_starts_marked(&self, starts: &[u32]) -> bool {
        let bit = 1u8 << vehicle::TRUCK;
        starts.iter().any(|&s| {
            let n = (s / 2) as usize;
            if n < self.map_nodes {
                (graph::closed_mask(self.nodes[n].flags, graph::FWD) | graph::closed_mask(self.nodes[n].flags, graph::BACK)) & bit != 0
            } else {
                self.vnode_start_mask(n) & bit != 0
            }
        })
    }

    /// The closed-to mask a prefab-internal start node reads: its item's first node, forward side when that node's
    /// forward item is the start item. 0 when the item or its first node is not in the graph.
    fn vnode_start_mask(&self, vnode: usize) -> u8 {
        let Some(node) = self.nodes.get(vnode) else { return 0 };
        let Some(it) = self.items.iter().find(|i| i.uid == node.uid) else { return 0 };
        let n0 = it.node0 as usize;
        if n0 >= self.map_nodes {
            return 0;
        }
        let n = &self.nodes[n0];
        graph::closed_mask(n.flags, if n.fwd == it.uid { graph::FWD } else { graph::BACK })
    }

    /// Both states of a node.
    pub fn states_of(node: u32) -> [u32; 2] {
        [node * 2, node * 2 + 1]
    }

    /// Bytes held by the graph (approximate: vectors and maps by their element sizes).
    pub fn bytes(&self) -> usize {
        use std::mem::size_of;
        self.nodes.capacity() * size_of::<GNode>()
            + self.edges.capacity() * size_of::<GEdge>()
            + self.first.capacity() * 4
            + self.items.capacity() * size_of::<GItem>()
            + self.node_by_uid.capacity() * (size_of::<(u64, u16)>() + 4 + 8)
            + self.snap.bytes()
            + self.exits.values().map(|v| v.len() * 24 + 48).sum::<usize>()
    }
}
