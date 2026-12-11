//! Where the truck is on the GPS route's entries (spec `gps-complete.md` 7.3, 7.8 steps 1-6): the truck's graph
//! location, the state and item matches, the position test, the full locate and the off-route test.
//!
//! The app fills a [`TruckIn`] each update: the pose and the map item under the truck. Everything else is read from
//! the GPS graph (prefab navigation curves, road lane sides, item bounds). Pieces of the spec whose data is not in
//! our map data are listed in `docs/process.md` and marked "missing" below; none is replaced by a stand-in.

use wts_nav::gps::shown::{DROP_M, DIRECTION_SPEED, MATCH_AHEAD, MATCH_BEHIND, Entry};
use wts_nav::gps::{GpsGraph, NONE, ikind, vehicle};

use crate::route::curve_t;

/// Half-size of the box of the nearest graph node (7.8 step 3).
pub const NEAR_BOX_M: f64 = 200.0;
/// Curves more than this far from the truck in height are skipped (7.8 step 3).
pub const CURVE_HEIGHT_M: f64 = 1.5;
/// Curves at or beyond this sideways distance are not kept (7.8 step 3).
pub const CURVE_SIDE_M: f64 = 3.2;
/// The other group wins when its best curve is more than this much closer (7.8 step 3).
pub const GROUP_CLOSER_M: f64 = 5.0;
/// Samples taken along each navigation curve (7.8 step 3).
pub const CURVE_SAMPLES: usize = 25;
/// Half-size of the box in which a ferry item is looked for when the player is on a ferry or train (7.8 step 3).
pub const FERRY_BOX_M: f64 = 3.1;

/// The map item under the truck (uid; road or prefab). The app reads it by gps-complete.md 15.1: the drive's downward
/// ray against item-tagged ground, else the invisible-item fallback (wts-app `ground_item.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Under {
    pub uid: u64,
    pub prefab: bool,
}

/// What the app reads from the truck each update.
#[derive(Clone, Copy, Debug, Default)]
pub struct TruckIn {
    pub pos: [f64; 3],
    /// Unit heading in the world.
    pub heading: [f64; 3],
    /// Signed speed along the heading (m/s).
    pub speed: f64,
    pub under: Option<Under>,
    /// The player is on a ferry or a train (7.8 step 3, no item under the truck).
    pub on_ferry: bool,
}

/// The truck's graph location (7.8 step 3): a graph node with a direction (`None` = any). A prefab's internal
/// navigation node is its vnode in the GPS graph, direction 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Loc {
    Node { node: u32, dir: Option<u8> },
    None,
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|k| a[k] * b[k]).sum()
}

/// The uid of the item a node leads to in `dir` (7.8 step 2b): forward item for direction 0, else backward; a
/// vnode has its prefab.
fn node_item(gps: &GpsGraph, node: u32, dir: Option<u8>) -> u64 {
    let n = &gps.nodes[node as usize];
    if n.vnode != u16::MAX {
        n.uid
    } else if dir == Some(0) {
        n.fwd
    } else {
        n.back
    }
}

/// A road's lane sides, `None` when the road has lanes on neither (not tested, 7.8 step 2c).
fn road_lanes(gps: &GpsGraph, item: u32) -> Option<wts_nav::gps::RoadSides> {
    gps.sides.get(item as usize).copied().flatten().filter(|s| s.fwd_lanes || s.back_lanes)
}

/// The road end whose traffic the truck is in (7.8 step 2c, 3): the side of the road curve the truck is on (right of
/// the curve in right-hand traffic runs to the second node; left of it in left-hand traffic), flipped when that
/// side has no lanes. `None` for a road with no lanes on either side. Mirrored roads: missing (the spec does not say
/// which road field marks one), so no flip is made for them.
pub fn road_toward(gps: &GpsGraph, item: u32, t: &TruckIn) -> Option<u32> {
    let it = gps.items.get(item as usize)?;
    let sides = road_lanes(gps, item)?;
    let c = gps.road_curve(item)?;
    let s = curve_t(&c, t.pos);
    let at = |s: f64| {
        let u = 1.0 - s;
        let w = [u * u * u, 3.0 * u * u * s, 3.0 * u * s * s, s * s * s];
        (0..3).map(|i| (0..4).map(|k| w[k] * c[k][i]).sum::<f64>()).collect::<Vec<_>>()
    };
    let (p, q) = (at(s), at((s + 1e-3).min(1.0)));
    let (d, r) = ([q[0] - p[0], q[2] - p[2]], [t.pos[0] - p[0], t.pos[2] - p[2]]);
    let d = if d[0] == 0.0 && d[1] == 0.0 {
        let p2 = at((s - 1e-3).max(0.0));
        [p[0] - p2[0], p[2] - p2[2]]
    } else {
        d
    };
    let right = [-d[1], d[0]];
    let on_right = r[0] * right[0] + r[1] * right[1] > 0.0;
    let mut to_second = on_right != sides.left_hand;
    if !(if to_second { sides.fwd_lanes } else { sides.back_lanes }) {
        to_second = !to_second;
    }
    Some(if to_second { it.node1 } else { it.node0 })
}

/// 7.8 step 2c: only a road with lanes on at least one side is tested; every other item passes.
fn position_ok(gps: &GpsGraph, entry: &Entry, item_uid: u64, t: &TruckIn) -> bool {
    let Some(item) = gps.item_by_uid(item_uid) else { return true };
    if gps.items[item as usize].kind != ikind::ROAD {
        return true;
    }
    road_toward(gps, item, t).is_none_or(|n| n == GpsGraph::node_of(entry.state))
}

/// Direction of a map node for a location on `item_uid` (7.8 step 3): 1 when the node has no forward item or its
/// forward item is this one, else 0.
fn dir_for(gps: &GpsGraph, node: u32, item_uid: u64) -> u8 {
    let n = &gps.nodes[node as usize];
    u8::from(n.fwd == 0 || n.fwd == item_uid)
}

/// 7.8 step 3, prefab under the truck: the navigation curve chosen by the truck's pose, as the graph node its target
/// navigation node is (`None` when no curve is kept or the node is not in the graph).
pub fn pick_curve(gps: &GpsGraph, uid: u64, t: &TruckIn) -> Option<u32> {
    // (alignment, sideways distance, target) of the best curve of each group: with the truck, against it.
    let mut best: [Option<(f64, f64, u32)>; 2] = [None, None];
    for c in gps.navs.get(&uid)? {
        let near = (0..CURVE_SAMPLES)
            .map(|k| c.at(k as f64 / (CURVE_SAMPLES - 1) as f64))
            .min_by(|a, b| dist(a.0, t.pos).total_cmp(&dist(b.0, t.pos)))?;
        if (near.0[1] - t.pos[1]).abs() > CURVE_HEIGHT_M {
            continue;
        }
        let side = (near.0[0] - t.pos[0]).hypot(near.0[2] - t.pos[2]);
        if side >= CURVE_SIDE_M {
            continue;
        }
        let a = dot(near.1, t.heading);
        let g = usize::from(a < 0.0);
        if best[g].is_none_or(|b| a.abs() > b.0) {
            best[g] = Some((a.abs(), side, c.target));
        }
    }
    let chosen = if t.speed > DIRECTION_SPEED {
        best[0]
    } else if t.speed < -DIRECTION_SPEED {
        best[1]
    } else {
        match (best[0], best[1]) {
            (Some(w), Some(a)) => {
                let (better, other) = if a.0 > w.0 { (a, w) } else { (w, a) };
                Some(if other.1 + GROUP_CLOSER_M < better.1 { other } else { better })
            }
            (w, a) => w.or(a),
        }
    };
    chosen.map(|c| c.2).filter(|&n| n != NONE)
}

/// The truck's graph location (7.8 step 3).
pub fn locate(gps: &GpsGraph, t: &TruckIn) -> Loc {
    let mut pos = t.pos;
    if let Some(u) = t.under {
        if let Some(item) = gps.item_by_uid(u.uid) {
            let kind = gps.items[item as usize].kind;
            if !u.prefab && kind == ikind::ROAD {
                if let Some(node) = road_toward(gps, item, t) {
                    let dir = u8::from(gps.nodes[node as usize].fwd == u.uid);
                    return Loc::Node { node, dir: Some(dir) };
                }
            } else if kind == ikind::PREFAB {
                if let Some(node) = pick_curve(gps, u.uid, t) {
                    let dir = if gps.nodes[node as usize].vnode != u16::MAX { 0 } else { dir_for(gps, node, u.uid) };
                    return Loc::Node { node, dir: Some(dir) };
                }
                // Fallback position: the prefab's exit point nearest the truck, else its map node with items on
                // both sides nearest the truck, else the truck.
                let exit = gps.exits.get(&u.uid).and_then(|v| v.iter().copied().min_by(|a, b| dist(*a, t.pos).total_cmp(&dist(*b, t.pos))));
                let both = || {
                    gps.item_nodes(item)
                        .iter()
                        .map(|&n| &gps.nodes[n as usize])
                        .filter(|n| n.vnode == u16::MAX && n.fwd != 0 && n.back != 0)
                        .map(|n| n.pos)
                        .min_by(|a, b| dist(*a, t.pos).total_cmp(&dist(*b, t.pos)))
                };
                if let Some(p) = exit.or_else(both) {
                    pos = p;
                }
            }
        }
    } else if t.on_ferry {
        // No item under the truck, on a ferry or train: a ferry item in a 3.1 m box. Missing after it: the
        // company-zone rule and the marker items of the 250 m box (our map data has neither).
        let hit = gps.items.iter().filter(|it| it.kind == ikind::FERRY).map(|it| gps.node_pos(it.node0)).find(|p| (0..3).all(|k| (p[k] - t.pos[k]).abs() <= FERRY_BOX_M));
        if let Some(p) = hit {
            pos = p;
        }
    }
    gps.nearest_map_node(pos, NEAR_BOX_M, vehicle::TRUCK).map_or(Loc::None, |node| Loc::Node { node, dir: None })
}


fn dir_matches(state: u32, dir: Option<u8>) -> bool {
    dir.is_none_or(|d| u32::from(d) == state & 1)
}

/// 7.8 step 2: the state match, then the item match, from `cur`. `None` when both miss or the rematch gives up.
pub fn rematch(gps: &GpsGraph, entries: &[Entry], cur: usize, loc: Loc, t: &TruckIn) -> Option<usize> {
    let n = entries.len();
    if n == 0 || cur >= n {
        return None;
    }
    let ahead = || (cur..(cur + MATCH_AHEAD + 1).min(n)).chain((cur.saturating_sub(MATCH_BEHIND)..cur).rev());
    let under_uid = t.under.map_or(0, |u| u.uid);
    let item = match loc {
        Loc::Node { node, dir } => {
            if let Some(k) = ahead().find(|&k| GpsGraph::node_of(entries[k].state) == node && dir_matches(entries[k].state, dir)) {
                return Some(k);
            }
            node_item(gps, node, dir)
        }
        Loc::None => under_uid,
    };
    if item == 0 {
        return None;
    }
    let entry_item = |k: usize| node_item(gps, GpsGraph::node_of(entries[k].state), Some((entries[k].state & 1) as u8));
    let ok = |k: usize| entry_item(k) == item && position_ok(gps, &entries[k], item, t);
    if ok(cur) {
        return Some(cur);
    }
    ahead().find(|&k| k != cur && ok(k))
}

/// The prefab's navigation nodes reached from `from` over the prefab's own edges, nearest first (breadth first).
fn flood_prefab(gps: &GpsGraph, from: u32, prefab: u64) -> Vec<u32> {
    let mut seen = vec![from];
    let mut i = 0;
    while i < seen.len() {
        let node = seen[i];
        i += 1;
        for s in GpsGraph::states_of(node) {
            for e in gps.edges_from(s) {
                if e.item != NONE && gps.item_uid(e.item) == prefab {
                    let to = GpsGraph::node_of(e.to);
                    if !seen.contains(&to) {
                        seen.push(to);
                    }
                }
            }
        }
    }
    seen.remove(0);
    seen
}

/// 7.8 step 5: the location in the whole route from `front`; the largest entry index of the item's points.
pub fn full_locate(gps: &GpsGraph, entries: &[Entry], front: usize, loc: Loc, t: &TruckIn) -> Option<usize> {
    let range = front.min(entries.len())..entries.len();
    let at = |node: u32, dir: Option<u8>| range.clone().find(|&k| GpsGraph::node_of(entries[k].state) == node && dir_matches(entries[k].state, dir));
    if let Loc::Node { node, dir } = loc {
        if let Some(k) = at(node, dir) {
            return Some(k);
        }
        let nd = &gps.nodes[node as usize];
        if nd.vnode != u16::MAX {
            for m in flood_prefab(gps, node, nd.uid) {
                if (m as usize) < gps.map_nodes {
                    let d = dir_for(gps, m, nd.uid);
                    if let Some(k) = at(m, Some(d)) {
                        return Some(k);
                    }
                }
            }
        }
    }
    let item = gps.item_by_uid(t.under?.uid)?;
    let road = gps.items[item as usize].kind == ikind::ROAD;
    let toward = if road { road_toward(gps, item, t) } else { None };
    let mut best: Option<usize> = None;
    for &p in gps.item_nodes(item) {
        if road && toward != Some(p) {
            continue;
        }
        if let Some(k) = at(p, None) {
            best = Some(best.map_or(k, |b| b.max(k)));
        }
    }
    best
}

/// A prefab none of whose nodes links to another item (7.8 step 4).
fn isolated(gps: &GpsGraph, uid: u64) -> bool {
    let Some(item) = gps.item_by_uid(uid) else { return false };
    gps.item_nodes(item).iter().map(|&n| &gps.nodes[n as usize]).filter(|n| n.vnode == u16::MAX).all(|n| [n.fwd, n.back].iter().all(|&o| o == 0 || o == uid))
}

/// The result of one update: the new current entry (or none) and whether the route is to be dropped and searched
/// again from the truck.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Located {
    pub cur: Option<usize>,
    pub drop: bool,
}

/// One update (7.8 steps 2-5, off-route test of 7.3): `plan_item` is the prefab the route was planned on (0 none),
/// `front` the first entry of the list.
pub fn update(gps: &GpsGraph, entries: &[Entry], cur: Option<usize>, front: usize, plan_item: u64, t: &TruckIn) -> Located {
    let Some(under) = t.under else {
        // 7.8 step 4: no current map item keeps the route; the match still runs for the location.
        let loc = locate(gps, t);
        let hit = cur.and_then(|c| rematch(gps, entries, c, loc, t)).or_else(|| full_locate(gps, entries, front, loc, t));
        return Located { cur: hit.or(cur), drop: false };
    };
    let first = entries.get(front).map_or(t.pos, |e| e.pos);
    if under.prefab && isolated(gps, under.uid) && under.uid != plan_item && dist(t.pos, first).powi(2) > DROP_M * DROP_M {
        return Located { cur, drop: true };
    }
    let loc = locate(gps, t);
    let hit = cur.and_then(|c| rematch(gps, entries, c, loc, t)).or_else(|| full_locate(gps, entries, front, loc, t));
    if hit.is_none() && under.prefab && under.uid == plan_item {
        // 7.3 planning-item exemption: on route before the match. Equivalent: the current entry stays.
        return Located { cur, drop: false };
    }
    Located { cur: hit, drop: hit.is_none() }
}
