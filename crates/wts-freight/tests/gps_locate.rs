//! Spec `gps-complete.md` 7.3 and 7.8 steps 2c, 3 and 4 on small synthetic GPS graphs (no game data): one test per
//! rule or branch, named by its section.

use std::collections::HashMap;

use wts_freight::gps_locate::{Loc, TruckIn, Under, locate, pick_curve, road_toward, update};
use wts_nav::gps::shown::Entry;
use wts_nav::gps::{GEdge, GItem, GNode, GeoCurve, GpsGraph, NONE, RoadSides, ekind, ikind, snap};

const ID: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

fn map_node(pos: [f64; 3], uid: u64, fwd: u64, back: u64, flags: u32) -> GNode {
    GNode { pos, uid, vnode: u16::MAX, flags, fwd, back, rot: ID }
}

fn vnode(pos: [f64; 3], prefab: u64, index: u16) -> GNode {
    GNode { pos, uid: prefab, vnode: index, flags: 0, fwd: 0, back: 0, rot: ID }
}

fn item(uid: u64, kind: u8, node0: u32, node1: u32) -> GItem {
    GItem { uid, kind, raw: 0, node0, node1 }
}

fn graph(nodes: Vec<GNode>, items: Vec<GItem>, links: &[(u32, u32, u32)], navs: HashMap<u64, Vec<GeoCurve>>, sides: Vec<Option<RoadSides>>, exits: HashMap<u64, Vec<[f64; 3]>>) -> GpsGraph {
    let map_nodes = nodes.iter().filter(|n| n.vnode == u16::MAX).count();
    let mut edges: Vec<GEdge> = links
        .iter()
        .map(|&(a, b, it)| GEdge { from: a * 2, to: b * 2, item: it, kind: ekind::PREFAB, flags: 0, closed: 0, class: 0xff, country: 0, tc: 1.0, s: 1.0, l: 1.0, cost: 1.0, t: 1.0, dist: 1.0, time: 1.0, ferry: false })
        .collect();
    edges.sort_by_key(|e| e.from);
    let mut first = vec![0u32; nodes.len() * 2 + 1];
    for e in &edges {
        first[e.from as usize + 1] += 1;
    }
    for i in 0..nodes.len() * 2 {
        first[i + 1] += first[i];
    }
    let node_by_uid = nodes.iter().enumerate().map(|(i, n)| ((n.uid, n.vnode), i as u32)).collect();
    let mut g = GpsGraph { nodes, edges, first, items, node_by_uid, params: Default::default(), map_nodes, side_misses: 0, snap: Default::default(), exits, navs, sides, company: Default::default() };
    g.snap = snap::Index::build(&g);
    g
}

fn truck(pos: [f64; 3], heading: [f64; 3], speed: f64, under: Option<Under>) -> TruckIn {
    TruckIn { pos, heading, speed, under, on_ferry: false }
}

const PREFAB: u64 = 0x100;
const ROAD: u64 = 0x200;

fn curve(p0: [f64; 3], p1: [f64; 3], target: u32) -> GeoCurve {
    let d = [(p1[0] - p0[0]), (p1[1] - p0[1]), (p1[2] - p0[2])];
    let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let d = d.map(|v| v / l);
    GeoCurve { p0, p1, d0: d, d1: d, target }
}

/// A prefab with two parallel navigation curves, one along +x (target: its vnode, graph node 2) and one back along
/// -x 1 m to the side (target: map node 1, which has no forward item).
fn two_curves() -> GpsGraph {
    let nodes = vec![map_node([0.0, 0.0, 0.0], 1, 0, PREFAB, 0), map_node([20.0, 0.0, 2.0], 2, 0, PREFAB, 0), vnode([20.0, 0.0, 0.0], PREFAB, 0)];
    let navs = HashMap::from([(PREFAB, vec![curve([0.0, 0.0, 0.0], [20.0, 0.0, 0.0], 2), curve([20.0, 0.0, 2.0], [0.0, 0.0, 2.0], 0)])]);
    graph(nodes, vec![item(PREFAB, ikind::PREFAB, 0, NONE)], &[(0, 1, 0), (1, 2, 0)], navs, vec![None], HashMap::new())
}

const X: [f64; 3] = [1.0, 0.0, 0.0];

/// 7.8 step 3: speed above +5 takes the curve running with the truck; its target is an internal node (vnode, dir 0).
#[test]
fn s7_8_3_speed_above_5_takes_the_curve_with_the_truck() {
    let g = two_curves();
    let t = truck([10.0, 0.0, 1.0], X, 8.0, Some(Under { uid: PREFAB, prefab: true }));
    assert_eq!(pick_curve(&g, PREFAB, &t), Some(2));
    assert_eq!(locate(&g, &t), Loc::Node { node: 2, dir: Some(0) });
}

/// 7.8 step 3: speed below -5 takes the curve running against the truck; its target is a map node with no forward
/// item, so direction 1.
#[test]
fn s7_8_3_speed_below_minus_5_takes_the_curve_against_the_truck() {
    let g = two_curves();
    let t = truck([10.0, 0.0, 1.0], X, -8.0, Some(Under { uid: PREFAB, prefab: true }));
    assert_eq!(locate(&g, &t), Loc::Node { node: 0, dir: Some(1) });
}

/// 7.8 step 3: between -5 and +5 the better-aligned group wins; the tie goes to the group with the truck.
#[test]
fn s7_8_3_between_the_speeds_the_better_aligned_group_wins() {
    let g = two_curves();
    let u = Some(Under { uid: PREFAB, prefab: true });
    // Heading nearly against the curves' direction: the group against the truck is better aligned.
    let h = [-0.99, 0.0, 0.14];
    assert_eq!(pick_curve(&g, PREFAB, &truck([10.0, 0.0, 1.0], h, 0.0, u)), Some(0));
    // Heading along +x: both groups equally aligned, the group with the truck wins.
    assert_eq!(pick_curve(&g, PREFAB, &truck([10.0, 0.0, 1.0], X, 0.0, u)), Some(2));
}

/// 7.8 step 3: a group with no kept curve at a forced speed gives no curve; the other group is not used.
#[test]
fn s7_8_3_forced_group_without_a_curve_gives_none() {
    let g = two_curves();
    // 2.9 m south of the curve at z = 2... only the +x curve (z = 0) is within 3.2 m sideways: 3.0 from it, 4.9 from the other.
    let t = truck([10.0, 0.0, -3.0], X, -8.0, None);
    assert_eq!(pick_curve(&g, PREFAB, &t), None);
    assert_eq!(pick_curve(&g, PREFAB, &truck([10.0, 0.0, -3.0], X, 8.0, None)), Some(2));
}

/// 7.8 step 3: curves 1.5 m or more above or below are skipped (more than 1.5 m); under 3.2 m sideways are kept.
#[test]
fn s7_8_3_height_and_sideways_limits() {
    let g = two_curves();
    assert!(pick_curve(&g, PREFAB, &truck([10.0, 1.4, 0.0], X, 8.0, None)).is_some(), "1.4 m in height is kept");
    assert!(pick_curve(&g, PREFAB, &truck([10.0, 1.6, 0.0], X, 8.0, None)).is_none(), "1.6 m in height is skipped");
    assert!(pick_curve(&g, PREFAB, &truck([10.0, 0.0, 3.1], X, 8.0, None)).is_some(), "3.1 m sideways is kept");
    assert!(pick_curve(&g, PREFAB, &truck([10.0, 0.0, -3.3], X, 8.0, None)).is_none(), "3.3 m sideways is not kept");
}

/// 7.8 step 3: a curve whose target node is not in the GPS graph falls through to the fallback position.
#[test]
fn s7_8_3_curve_target_outside_the_graph_falls_through() {
    let nodes = vec![map_node([0.0, 0.0, 0.0], 1, 0, PREFAB, 0), map_node([500.0, 0.0, 0.0], 2, 0, PREFAB, 0)];
    let navs = HashMap::from([(PREFAB, vec![curve([0.0, 0.0, 0.0], [20.0, 0.0, 0.0], NONE)])]);
    let g = graph(nodes, vec![item(PREFAB, ikind::PREFAB, 0, NONE)], &[(0, 1, 0)], navs, vec![None], HashMap::new());
    let t = truck([10.0, 0.0, 0.0], X, 8.0, Some(Under { uid: PREFAB, prefab: true }));
    assert_eq!(locate(&g, &t), Loc::Node { node: 0, dir: None }, "the truck position, nearest graph node");
}

fn bare_prefab(exits: &[[f64; 3]], both_sides: bool) -> GpsGraph {
    let other = if both_sides { 0x999 } else { 0 };
    let nodes = vec![map_node([0.0, 0.0, 0.0], 1, PREFAB, 0, 0), map_node([60.0, 0.0, 0.0], 2, PREFAB, other, 0), map_node([100.0, 0.0, 0.0], 3, PREFAB, 0, 0)];
    graph(nodes, vec![item(PREFAB, ikind::PREFAB, 0, NONE)], &[(0, 1, 0), (1, 2, 0)], HashMap::new(), vec![None], HashMap::from([(PREFAB, exits.to_vec())]))
}

/// 7.8 step 3 fallback: the prefab's flag-0x400 point nearest the truck decides, not the truck position.
#[test]
fn s7_8_3_fallback_uses_the_nearest_0x400_point() {
    let g = bare_prefab(&[[100.0, 0.0, 0.0], [200.0, 0.0, 0.0]], false);
    let t = truck([40.0, 0.0, 0.0], X, 0.0, Some(Under { uid: PREFAB, prefab: true }));
    assert_eq!(locate(&g, &t), Loc::Node { node: 2, dir: None });
}

/// 7.8 step 3 fallback: with no 0x400 point, the map node with items on both sides nearest the truck.
#[test]
fn s7_8_3_fallback_without_0x400_uses_the_node_with_items_on_both_sides() {
    let g = bare_prefab(&[], true);
    let t = truck([10.0, 0.0, 0.0], X, 0.0, Some(Under { uid: PREFAB, prefab: true }));
    // The truck is 10 m from node 0; node 1 (60 m) has items on both sides and wins.
    assert_eq!(locate(&g, &t), Loc::Node { node: 1, dir: None });
    // With neither, the truck position: node 0 is nearest.
    let g = bare_prefab(&[], false);
    assert_eq!(locate(&g, &t), Loc::Node { node: 0, dir: None });
}

/// A straight road from (0,0,0) to (0,0,-100) (nodes face -Z); `fwd` = lanes in the first-to-second direction.
fn road(fwd: bool, back: bool, left_hand: bool) -> GpsGraph {
    let nodes = vec![map_node([0.0, 0.0, 0.0], 1, ROAD, 0, 0), map_node([0.0, 0.0, -100.0], 2, 0, ROAD, 0)];
    graph(nodes, vec![item(ROAD, ikind::ROAD, 0, 1)], &[(0, 1, 0)], HashMap::new(), vec![Some(RoadSides { left_hand, fwd_lanes: fwd, back_lanes: back })], HashMap::new())
}

fn side(g: &GpsGraph, x: f64) -> Option<u32> {
    road_toward(g, 0, &truck([x, 0.0, -50.0], [0.0, 0.0, -1.0], 0.0, None))
}

/// 7.8 step 2c: right-hand traffic, both sides with lanes: the truck on the right drives toward the second node.
#[test]
fn s7_8_2c_side_of_the_road_picks_the_end() {
    let g = road(true, true, false);
    assert_eq!(side(&g, 2.0), Some(1), "right of the curve");
    assert_eq!(side(&g, -2.0), Some(0), "left of the curve");
}

/// 7.8 step 2c: the side flips when that side has no lanes (a one-sided road).
#[test]
fn s7_8_2c_side_without_lanes_flips() {
    let g = road(false, true, false);
    assert_eq!(side(&g, 2.0), Some(0), "right side has no lanes: flipped to the first node");
    assert_eq!(side(&g, -2.0), Some(0));
    let g = road(true, false, false);
    assert_eq!(side(&g, -2.0), Some(1), "left side has no lanes: flipped to the second node");
}

/// 7.8 step 2c: left-hand traffic swaps the sides.
#[test]
fn s7_8_2c_left_hand_traffic_swaps_the_sides() {
    let g = road(true, true, true);
    assert_eq!(side(&g, 2.0), Some(0));
    assert_eq!(side(&g, -2.0), Some(1));
}

/// 7.8 step 2c: a road with lanes on neither side is not tested (every entry passes, no end is chosen).
#[test]
fn s7_8_2c_road_without_lanes_is_not_tested() {
    let g = road(false, false, false);
    assert_eq!(side(&g, 2.0), None);
}

/// 7.8 step 3 road branch: the road end's node, direction 1 when the node's forward item is this road.
#[test]
fn s7_8_3_road_under_the_truck_gives_the_end_node_and_direction() {
    let g = road(true, true, false);
    let u = Some(Under { uid: ROAD, prefab: false });
    assert_eq!(locate(&g, &truck([2.0, 0.0, -50.0], [0.0, 0.0, -1.0], 0.0, u)), Loc::Node { node: 1, dir: Some(0) });
    assert_eq!(locate(&g, &truck([-2.0, 0.0, -50.0], [0.0, 0.0, -1.0], 0.0, u)), Loc::Node { node: 0, dir: Some(1) });
}

/// 7.8 step 3 nearest graph node: the items whose bounds meet the box count, not only nodes inside it. A road with
/// both nodes 300 m away still has its nodes considered when its bounds cross the 200 m box; of equal distances the
/// first wins.
#[test]
fn s7_8_3_nearest_node_takes_items_whose_bounds_meet_the_box() {
    let nodes = vec![map_node([-300.0, 0.0, 0.0], 1, ROAD, 0, 0), map_node([300.0, 0.0, 0.0], 2, 0, ROAD, 0)];
    let g = graph(nodes, vec![item(ROAD, ikind::ROAD, 0, 1)], &[(0, 1, 0)], HashMap::new(), vec![None], HashMap::new());
    assert_eq!(g.nearest_map_node([0.0, 0.0, 0.0], 200.0, 0), Some(0));
    assert_eq!(g.nearest_map_node([0.0, 0.0, 5000.0], 200.0, 0), None, "bounds far from the box: no meeting");
}

/// 7.8 step 3: items closed to the player's vehicle mode are skipped; a strictly smaller distance wins.
#[test]
fn s7_8_3_nearest_node_skips_items_closed_to_the_truck_and_first_of_equals_wins() {
    // Node flag bit 5 closes the forward-item side to class 0 (truck): the item `ROAD` is closed.
    let nodes = vec![map_node([10.0, 0.0, 0.0], 1, ROAD, 0, 1 << 5), map_node([20.0, 0.0, 0.0], 2, 0, ROAD, 0), map_node([-30.0, 0.0, 0.0], 3, PREFAB, 0, 0), map_node([30.0, 0.0, 0.0], 4, 0, PREFAB, 0)];
    let items = vec![item(ROAD, ikind::ROAD, 0, 1), item(PREFAB, ikind::PREFAB, 2, NONE)];
    let g = graph(nodes, items, &[(0, 1, 0), (2, 3, 1)], HashMap::new(), vec![None, None], HashMap::new());
    assert_eq!(g.nearest_map_node([0.0; 3], 200.0, 0), Some(2), "the closed road's nodes are skipped; -30 and +30 tie, the first wins");
    assert_eq!(g.nearest_map_node([0.0; 3], 200.0, 1), Some(0), "not closed to a bus: the road's near node");
}

/// 7.8 step 3, no item under the truck, player on a ferry or train: a ferry item in a 3.1 m box gives the position.
#[test]
fn s7_8_3_ferry_item_in_a_3_1_m_box_when_on_a_ferry() {
    let nodes = vec![map_node([998.0, 0.0, 0.0], 1, ROAD, 0, 0), map_node([1004.5, 0.0, 0.0], 2, 0, ROAD, 0), map_node([1003.0, 0.0, 0.0], 3, 0, 0, 0)];
    let items = vec![item(ROAD, ikind::ROAD, 0, 1), item(0x300, ikind::FERRY, 2, NONE)];
    let g = graph(nodes, items, &[(0, 1, 0)], HashMap::new(), vec![None, None], HashMap::new());
    let mut t = truck([1000.0, 0.0, 0.0], X, 0.0, None);
    assert_eq!(locate(&g, &t), Loc::Node { node: 0, dir: None }, "off a ferry: the truck position");
    t.on_ferry = true;
    assert_eq!(locate(&g, &t), Loc::Node { node: 1, dir: None }, "on a ferry: from the ferry item's position");
    t.pos[0] = 1010.0;
    assert_eq!(locate(&g, &t), Loc::Node { node: 1, dir: None }, "ferry item beyond the 3.1 m box: the truck position");
}

fn entry(node: u32, pos: [f64; 3]) -> Entry {
    Entry { state: node * 2, item: 0, pos, ..Default::default() }
}

/// A prefab with two map nodes 49 m apart; `other` is the uid on node B's back side (0: nothing links away).
fn yard(other: u64) -> (GpsGraph, Vec<Entry>) {
    let nodes = vec![map_node([0.0, 0.0, 0.0], 1, PREFAB, 0, 0), map_node([49.0, 0.0, 0.0], 2, PREFAB, other, 0)];
    let g = graph(nodes, vec![item(PREFAB, ikind::PREFAB, 0, NONE)], &[(0, 1, 0)], HashMap::new(), vec![None], HashMap::new());
    let e = vec![entry(0, [0.0; 3]), entry(1, [49.0, 0.0, 0.0])];
    (g, e)
}

fn under() -> TruckIn {
    truck([0.0; 3], X, 0.0, Some(Under { uid: PREFAB, prefab: true }))
}

/// 7.8 step 4: on an isolated prefab (no node links to another item) more than 50 m from the first entry
/// (squared distance against 2,500) the route is dropped; exactly at the limit and nearer it is not.
#[test]
fn s7_8_4_isolated_prefab_drops_the_route_beyond_50_m() {
    let (g, e) = yard(0);
    let mut t = under();
    t.pos = [50.1, 0.0, 0.0];
    assert!(update(&g, &e, Some(0), 0, 0, &t).drop, "50.1 m from the first entry");
    t.pos = [50.0, 0.0, 0.0];
    assert!(!update(&g, &e, Some(0), 0, 0, &t).drop, "50.0 m: squared 2,500 is not more than 2,500");
    t.pos = [49.9, 0.0, 0.0];
    let got = update(&g, &e, Some(0), 0, 0, &t);
    assert!(!got.drop && got.cur == Some(1), "49.9 m: the normal match runs, the nearest node is entry 1's: {got:?}");
}

/// 7.8 step 4: a prefab whose node links to another item is not isolated: no 50 m rule, the normal match decides.
#[test]
fn s7_8_4_prefab_linked_to_another_item_is_not_isolated() {
    let (g, e) = yard(0x777);
    let mut t = under();
    t.pos = [60.0, 0.0, 0.0];
    let got = update(&g, &e, Some(0), 0, 0, &t);
    assert!(!got.drop && got.cur == Some(1), "{got:?}");
}

/// 7.3: the planning-item exemption: an isolated prefab equal to the stored item is never dropped, however far.
#[test]
fn s7_3_planning_item_exempts_an_isolated_prefab_from_the_50_m_drop() {
    let (g, e) = yard(0);
    let mut t = under();
    t.pos = [400.0, 0.0, 0.0];
    assert!(update(&g, &e, Some(0), 0, PREFAB, &t).drop == false);
    assert!(update(&g, &e, Some(0), 0, 0x555, &t).drop, "a different stored item: the 50 m test runs");
}
