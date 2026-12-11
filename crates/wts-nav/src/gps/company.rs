//! The navcache company node (spec `gps-complete.md` 3.5, 9.3c): the point P of a company and the
//! nearest-node query that turns it into the node an offer flood starts from or ends at.
//!
//! P: the company prefab's exit (nav flag 0x400 map point) nearest the company item, placed in f32 by the
//! item placement of 14.1, read as double cell x 512 + local, put on the 1/256 m grid (half away from zero)
//! and converted back by integer -> f32 x 0.00390625. Without an exit, the prefab map node nearest the item
//! with an item on both sides; else the item position.
//!
//! Query (3.5 step 3, 9.3c): box half-size 200 m, map nodes only, vehicle class 0. Items are visited in
//! order; inside a road node 0 then node 1 (the map node positions), inside a prefab its control-node
//! records in table order (the descriptor's control node placed in f32 by 14.1). d² = (dx·dx + dy·dy) +
//! dz·dz in f32 against the f32 P; a strictly smaller d² replaces the best, so on an exact tie the first
//! visit wins. An item is skipped when node 0's "closed to" bits hold the truck bit, and a prefab with no
//! neighbour on any node is skipped. A point counts when every item at its node is a kept road or prefab
//! (2.1 drops hidden, secret and DLC-guarded items, the same bits 3.5 names) and the item has a way out
//! from that point (road: a lane list in that direction; prefab: the control-node record has a
//! connection), or else the item on the node's other side has one at that node.
//!
//! Visit order: the query walks a bounding-volume tree whose build order is deferred in the spec (9.3c); it
//! decides only exact f32 ties across items, which the spec lists as traced data (see [`Query::ties`]).
//! Here items are visited in graph item order.

use std::collections::HashMap;

use super::graph::{FWD, closed_mask};
use super::load::Defs;
use super::{GpsGraph, NONE, ekind, ikind, place};
use crate::build::Raw;

/// Box half-size of the navcache query (3.5 step 3).
pub const HALF: f32 = 200.0;
const CELL: f32 = 256.0;

/// One point an item offers to the query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub node: u32,
    pub pos: [f32; 3],
    /// The item has a way out from this point (3.5 step 3 per-point test), before the other-side fallback.
    pub own: bool,
    /// The point counts: hidden test on every item at the node, and `own` or the other item's point passes.
    pub pass: bool,
}

/// One item as the query sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QItem {
    /// Skipped before its points are looked at: closed to trucks at node 0, or an isolated prefab.
    pub skip: bool,
    pub points: Vec<Point>,
}

/// The query's items and a grid over their points.
#[derive(Debug, Default)]
pub struct Index {
    pub items: Vec<QItem>,
    cells: HashMap<(i32, i32), Vec<u32>>,
}

/// A query result: the winning (node, d²) and every node whose d² equals it exactly, in visit order.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub node: u32,
    pub d2: f32,
    pub ties: Vec<u32>,
}

fn cell(v: f32) -> i32 {
    (v / CELL).floor() as i32
}

/// The 1/256 m grid step of P (9.3c): the double value times 256, rounded half away from zero.
pub fn grid(v: f64) -> i64 {
    let s = v * 256.0;
    (if s < 0.0 { s - 0.5 } else { s + 0.5 }).trunc() as i64
}

/// P as the query holds it: each grid step converted integer -> f32 and x 0.00390625 (9.3c).
pub fn p32(p: [f64; 3]) -> [f32; 3] {
    p.map(|v| grid(v) as f32 * 0.003_906_25)
}

/// d² in f32 as the query computes it: (dx·dx + dy·dy) + dz·dz.
pub fn d2(a: [f32; 3], p: [f32; 3]) -> f32 {
    let (dx, dy, dz) = (a[0] - p[0], a[1] - p[1], a[2] - p[2]);
    (dx * dx + dy * dy) + dz * dz
}

impl Index {
    /// Builds the query items from the loaded map (parallel to `g.items`; ferries get an empty item).
    pub(crate) fn build(raw: &Raw, defs: &Defs, g: &GpsGraph) -> Index {
        let item_of: HashMap<u64, u32> = g.items.iter().enumerate().filter(|(_, it)| it.kind != ikind::FERRY).map(|(i, it)| (it.uid, i as u32)).collect();
        // Road directions that have lanes: the road's own edges (the builder makes one per lane list).
        let mut road_out = vec![[false; 2]; g.items.len()];
        for e in g.edges.iter().filter(|e| e.kind == ekind::ROAD) {
            let it = &g.items[e.item as usize];
            let from = GpsGraph::node_of(e.from);
            if from == it.node0 {
                road_out[e.item as usize][0] = true;
            } else if from == it.node1 {
                road_out[e.item as usize][1] = true;
            }
        }
        let skip_closed = |it_uid: u64, n0: u32| -> bool {
            if n0 == NONE {
                return false;
            }
            let n = &g.nodes[n0 as usize];
            let side = if n.fwd == it_uid { FWD } else { 1 - FWD };
            closed_mask(n.flags, side) & 1 != 0
        };
        let mut items: Vec<QItem> = vec![QItem::default(); g.items.len()];
        for (i, it) in g.items.iter().enumerate() {
            match it.kind {
                ikind::ROAD => {
                    let pts = [(it.node0, road_out[i][0]), (it.node1, road_out[i][1])];
                    items[i].skip = skip_closed(it.uid, it.node0);
                    items[i].points = pts.iter().filter(|(n, _)| *n != NONE).map(|&(n, own)| Point { node: n, pos: g.nodes[n as usize].pos.map(|v| v as f32), own, pass: false }).collect();
                }
                ikind::PREFAB => {
                    let p = &raw.prefabs[it.raw as usize];
                    let Some(def) = defs.prefabs.get(&p.model) else { continue };
                    let n = def.nodes.len();
                    if n == 0 || it.node0 == NONE {
                        continue;
                    }
                    let node0 = &g.nodes[it.node0 as usize];
                    let origin = usize::from(p.origin) % n;
                    let (opos, odir) = def.nodes[origin];
                    let pl = place::placement(opos, odir, place::to_fixed(node0.pos), node0.rot);
                    let isolated = p.nodes.iter().all(|u| {
                        let Some(&gn) = g.node_by_uid.get(&(*u, u16::MAX)) else { return true };
                        let nd = &g.nodes[gn as usize];
                        let other = if nd.fwd == p.uid { nd.back } else { nd.fwd };
                        other == 0 || other == p.uid
                    });
                    items[i].skip = isolated || skip_closed(p.uid, it.node0);
                    for rec in def.nav.iter().filter(|r| r.kind == 0) {
                        let ni = usize::from(rec.index);
                        if ni >= n {
                            continue;
                        }
                        let slot = (ni + n - origin) % n;
                        let Some(&gn) = p.nodes.get(slot).and_then(|u| g.node_by_uid.get(&(*u, u16::MAX))) else { continue };
                        let pos = place::world(place::cell_add(pl.at, place::split(place::rotate1(def.nodes[ni].0, pl.q_item))));
                        items[i].points.push(Point { node: gn, pos, own: !rec.connections.is_empty(), pass: false });
                    }
                }
                _ => {}
            }
        }
        // Hidden test (every item at the node is kept) and the other-side fallback of the point test.
        let own_at = |items: &[QItem], item: u32, node: u32| items[item as usize].points.iter().any(|p| p.node == node && p.own);
        let mut pass: Vec<Vec<bool>> = Vec::with_capacity(items.len());
        for (i, qi) in items.iter().enumerate() {
            let uid = g.items[i].uid;
            pass.push(
                qi.points
                    .iter()
                    .map(|p| {
                        let nd = &g.nodes[p.node as usize];
                        let kept = |u: u64| u == 0 || item_of.contains_key(&u);
                        if !kept(nd.fwd) || !kept(nd.back) {
                            return false;
                        }
                        if p.own {
                            return true;
                        }
                        let other = if nd.fwd == uid { nd.back } else { nd.fwd };
                        other != 0 && other != uid && item_of.get(&other).is_some_and(|&o| own_at(&items, o, p.node))
                    })
                    .collect(),
            );
        }
        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, (qi, ps)) in items.iter_mut().zip(pass).enumerate() {
            for (p, ok) in qi.points.iter_mut().zip(ps) {
                p.pass = ok;
                let list = cells.entry((cell(p.pos[0]), cell(p.pos[2]))).or_default();
                if list.last() != Some(&(i as u32)) {
                    list.push(i as u32);
                }
            }
        }
        for list in cells.values_mut() {
            list.sort_unstable();
            list.dedup();
        }
        Index { items, cells }
    }

    /// Builds an index from query items directly (tests and synthetic graphs).
    pub fn from_items(items: Vec<QItem>) -> Index {
        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, qi) in items.iter().enumerate() {
            for p in &qi.points {
                cells.entry((cell(p.pos[0]), cell(p.pos[2]))).or_default().push(i as u32);
            }
        }
        for list in cells.values_mut() {
            list.sort_unstable();
            list.dedup();
        }
        Index { items, cells }
    }

    /// The query of 3.5 step 3 at the f32 point `p` (see [`p32`]).
    pub fn query(&self, p: [f32; 3]) -> Option<Query> {
        let mut visit: Vec<u32> = Vec::new();
        for cx in cell(p[0] - HALF)..=cell(p[0] + HALF) {
            for cz in cell(p[2] - HALF)..=cell(p[2] + HALF) {
                if let Some(list) = self.cells.get(&(cx, cz)) {
                    visit.extend_from_slice(list);
                }
            }
        }
        visit.sort_unstable();
        visit.dedup();
        let mut best: Option<Query> = None;
        for i in visit {
            let qi = &self.items[i as usize];
            if qi.skip {
                continue;
            }
            for pt in qi.points.iter().filter(|pt| pt.pass) {
                if (0..3).any(|k| (pt.pos[k] - p[k]).abs() > HALF) {
                    continue;
                }
                let d = d2(pt.pos, p);
                match &mut best {
                    Some(b) if d < b.d2 => *b = Query { node: pt.node, d2: d, ties: vec![pt.node] },
                    Some(b) if d == b.d2 => {
                        if !b.ties.contains(&pt.node) {
                            b.ties.push(pt.node);
                        }
                    }
                    Some(_) => {}
                    None => best = Some(Query { node: pt.node, d2: d, ties: vec![pt.node] }),
                }
            }
        }
        best
    }
}

/// The company point P (gps-complete 3.3; 3.5 steps 1-2) in double, before the grid: the exit (f32-placed, [`GpsGraph::exits`])
/// nearest the company item, else the nearest of `gates` (prefab map nodes with an item on both sides), else
/// the item position. Ties go to the first in file order.
pub fn company_point(g: &GpsGraph, item_pos: [f64; 3], prefab: u64, gates: &[[f64; 3]]) -> [f64; 3] {
    let d2 = |q: &[f64; 3]| (0..3).map(|i| (q[i] - item_pos[i]).powi(2)).sum::<f64>();
    let nearest = |it: &mut dyn Iterator<Item = &[f64; 3]>| it.min_by(|a, b| d2(a).total_cmp(&d2(b))).copied();
    let exits = g.exits.get(&prefab).filter(|_| prefab != 0);
    exits.and_then(|e| nearest(&mut e.iter())).or_else(|| nearest(&mut gates.iter())).unwrap_or(item_pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(node: u32, pos: [f32; 3], pass: bool) -> Point {
        Point { node, pos, own: pass, pass }
    }

    fn bare(exits: Vec<(u64, Vec<[f64; 3]>)>) -> GpsGraph {
        GpsGraph { nodes: vec![], edges: vec![], first: vec![], items: vec![], node_by_uid: HashMap::new(), params: Default::default(), map_nodes: 0, side_misses: 0, snap: Default::default(), exits: exits.into_iter().collect(), navs: HashMap::new(), sides: vec![], company: Default::default() }
    }

    #[test]
    fn s3_3_p_is_the_nearest_exit_else_the_nearest_gate_else_the_item() {
        // gps-complete 3.3 steps 1, 3: the exit nearest the company item; with none, the nearest gate; else the item itself.
        let item = [100.0, 0.0, 0.0];
        let g = bare(vec![(7, vec![[160.0, 0.0, 0.0], [110.0, 0.0, 0.0]])]);
        assert_eq!(company_point(&g, item, 7, &[[101.0, 0.0, 0.0]]), [110.0, 0.0, 0.0], "an exit wins over a closer gate");
        assert_eq!(company_point(&g, item, 8, &[[190.0, 0.0, 0.0], [105.0, 0.0, 0.0]]), [105.0, 0.0, 0.0]);
        assert_eq!(company_point(&g, item, 8, &[]), item);
        assert_eq!(company_point(&g, item, 0, &[]), item, "prefab 0 has no exits");
    }

    #[test]
    fn s9_3c_p_goes_to_the_grid_half_away_from_zero_then_f32() {
        // Modesto (9.3c pass 13): the f32-placed exit lands on step -27,950,778 = stock's P; the f64 exit on -27,950,777.
        assert_eq!(grid(-109_182.725_39), -27_950_778);
        assert_eq!(grid(-109_182.721_48), -27_950_777);
        assert_eq!(p32([-109_182.725_39, 7.003_9, -3_093.800_8]), [-109_182.73, 7.003_906_3, -3_093.800_8]);
        // Half a step rounds away from zero on both sides.
        assert_eq!(grid(1.0 / 512.0), 1);
        assert_eq!(grid(-1.0 / 512.0), -1);
        // Beyond 65,536 m the int -> f32 step rounds again to the 1/128 m grid.
        assert_eq!(p32([70_000.0 + 1.0 / 256.0, 0.0, 0.0])[0], 70_000.0);
    }

    #[test]
    fn s9_3c_strictly_smaller_d2_wins_so_the_first_visit_keeps_an_exact_tie() {
        let idx = Index::from_items(vec![
            QItem { skip: false, points: vec![pt(7, [10.0, 0.0, 0.0], true)] },
            QItem { skip: false, points: vec![pt(8, [-10.0, 0.0, 0.0], true), pt(9, [0.0, 0.0, 11.0], true)] },
        ]);
        let q = idx.query([0.0; 3]).unwrap();
        assert_eq!((q.node, q.d2), (7, 100.0));
        assert_eq!(q.ties, vec![7, 8], "both tied nodes are reported, first visit first");
    }

    #[test]
    fn s3_5_skipped_items_and_failing_points_give_no_node_and_the_box_is_200_m() {
        // gps-complete 17 (company yard start: 200 m box)
        let idx = Index::from_items(vec![
            QItem { skip: true, points: vec![pt(1, [1.0, 0.0, 0.0], true)] },
            QItem { skip: false, points: vec![pt(2, [2.0, 0.0, 0.0], false), pt(3, [150.0, 0.0, 0.0], true), pt(4, [0.0, 0.0, 200.5], true)] },
        ]);
        assert_eq!(idx.query([0.0; 3]).unwrap().node, 3);
        let none = Index::from_items(vec![QItem { skip: false, points: vec![pt(4, [0.0, 0.0, 200.5], true)] }]);
        assert_eq!(none.query([0.0; 3]), None, "3.5 step 4: nothing in the box, no navcache entry");
    }

    #[test]
    fn s3_5_d2_is_f32_dx2_plus_dy2_then_dz2() {
        let a = [1.0e-4f32, 3.0, 4.0];
        let (dx, dy, dz) = (a[0], a[1], a[2]);
        assert_eq!(d2(a, [0.0; 3]).to_bits(), ((dx * dx + dy * dy) + dz * dz).to_bits());
    }
}
