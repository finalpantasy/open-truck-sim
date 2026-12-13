//! Spawn points of prefab items (traffic-complete 2.2 "other lane items", 2.3, 27.38). A prefab's candidate is one of its
//! nodes (the farthest from the owner that is still inside remove_max); the lanes of the point are the lane parts whose curve
//! chords cross a cross-line through the node, perpendicular to the point direction (27.62), then the 15 m / same-item
//! successor / 30 m filter. The node set is the item's own map nodes (wts-nav `prefab_nodes`, 27.55).

/// Search radius around a node for the lane that gives the point its direction (our stand-in: wts-nav keeps no node direction).
pub const NODE_SEARCH: f64 = 10.0;
/// The length that must remain past the point (2.3 item 2) and the length a successor needs to replace a short lane (2.3 item 3).
pub const MIN_REMAIN: f64 = 15.0;
pub const SUCCESSOR_MIN: f64 = 30.0;
/// Half-length of the cross-line (27.62 item 2). INFERRED (about 27 m from stock rows, not read from code).
pub const CROSS_HALF: f64 = 27.0;
/// Both the chord and the cross-line extend this fraction past their ends (27.62 item 2).
pub const END_TOLERANCE: f64 = 0.06;
/// A lane qualifies only within this height difference of the node (27.62 item 2).
pub const HEIGHT_TOL: f64 = 4.0;

/// One lane of a prefab item: its polyline (world x, z), its edge and whether nothing leads into it.
pub struct PLane {
    /// The lane's first curve.
    pub edge: u32,
    /// Every curve of the lane with the distance along the lane where it starts (first: 0); empty for a one-curve lane.
    pub parts: Vec<(u32, f64)>,
    pub pts: Vec<[f64; 2]>,
    /// Height of each vertex of `pts`.
    pub ys: Vec<f64>,
    pub unlinked_start: bool,
    /// The item's other lanes that the last curve leads into (head curve, whole length): the same-item successors of 2.3 item 3.
    pub succ: Vec<(u32, f32)>,
}

/// A point of one node and one direction. `lanes` are (edge, distance along the lane) ascending by the order given.
pub struct PPoint {
    pub node: usize,
    pub pos: [f64; 2],
    pub dir: [f32; 2],
    pub lanes: Vec<(u32, f32)>,
    /// Whole length of each lane of `lanes` (same order): the sum of its curves (27.56).
    pub lane_len: Vec<f32>,
    /// A lane of the point starts at the node with nothing leading in: a second-source end (2.2 item 5g).
    pub unlinked: bool,
}


/// 27.56: a prefab lane is a chain of curves. `edges` are the item's curves in lane order; `succ` gives a curve's successors
/// (all of them, inside the item or not). A curve continues into its successor when it has exactly one successor, that successor
/// is a curve of the item and nothing else of the item leads into it. Each chain starts at a curve nothing continues into; a ring
/// that has no such curve is cut at its first curve.
pub fn chains(edges: &[u32], succ: impl Fn(u32) -> Vec<u32>) -> Vec<Vec<u32>> {
    let in_item = |e: u32| edges.contains(&e);
    let mut preds: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    for &e in edges {
        for s in succ(e) {
            if in_item(s) {
                *preds.entry(s).or_default() += 1;
            }
        }
    }
    let next = |e: u32| -> Option<u32> {
        let s = succ(e);
        (s.len() == 1 && in_item(s[0]) && preds.get(&s[0]) == Some(&1) && s[0] != e).then(|| s[0])
    };
    let continued: std::collections::HashSet<u32> = edges.iter().filter_map(|&e| next(e)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for &head in edges.iter().filter(|e| !continued.contains(e)).chain(edges.iter()) {
        if seen.contains(&head) {
            continue;
        }
        let mut chain = vec![head];
        seen.insert(head);
        while let Some(n) = next(*chain.last().unwrap()) {
            if !seen.insert(n) {
                break;
            }
            chain.push(n);
        }
        out.push(chain);
    }
    out
}

/// 27.75 items 2 and 4: a stock prefab lane part is a whole ROUTE of the item, from an entry curve (no same-item predecessor) along
/// every successor branch to an exit curve (no same-item successor). A fork does not cut a route: it yields one route per branch with the
/// shared prefix in each. A merge curve (two or more same-item predecessors) ends the routes that reach it and starts its own: 27.57 item 1 (code) and the us_12 lanes of 56.8 / 57.0 m (27.56 item 3) stop before the merge; 27.75 item 2 sums X's 38.71 m part through the merge curve 228039, which this does not reproduce (RT-X-MERGE, open). A route never revisits a curve; a ring with no entry curve starts at its
/// first curve. `edges` are the item's curves, `succ` gives all successors of a curve (inside the item or not).
pub fn routes(edges: &[u32], succ: impl Fn(u32) -> Vec<u32>) -> Vec<Vec<u32>> {
    let in_item = |e: u32| edges.contains(&e);
    let inside = |e: u32| -> Vec<u32> { succ(e).into_iter().filter(|&s| in_item(s)).collect() };
    let mut preds: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    for &e in edges {
        for s in inside(e) {
            *preds.entry(s).or_default() += 1;
        }
    }
    let merge = |e: u32| preds.get(&e).is_some_and(|&n| n >= 2);
    let mut heads: Vec<u32> = edges.iter().copied().filter(|e| !preds.contains_key(e) || merge(*e)).collect();
    if heads.is_empty() {
        heads = edges.first().copied().into_iter().collect();
    }
    let mut out = Vec::new();
    let mut path = Vec::new();
    for h in heads {
        walk(h, &inside, &merge, &mut path, &mut out);
    }
    out
}

fn walk(e: u32, inside: &dyn Fn(u32) -> Vec<u32>, merge: &dyn Fn(u32) -> bool, path: &mut Vec<u32>, out: &mut Vec<Vec<u32>>) {
    path.push(e);
    let next: Vec<u32> = inside(e).into_iter().filter(|s| !path.contains(s) && !merge(*s)).collect();
    if next.is_empty() {
        out.push(path.clone());
    }
    for s in next {
        walk(s, inside, merge, path, out);
    }
    path.pop();
}

impl PLane {
    /// The curve under distance `s` along the lane and the distance along that curve.
    fn locate(&self, s: f64) -> (u32, f32) {
        let mut at = (self.edge, s);
        for &(e, start) in &self.parts {
            if start <= s {
                at = (e, s - start);
            }
        }
        (at.0, at.1 as f32)
    }
}

fn seg_len(a: [f64; 2], b: [f64; 2]) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

/// 2.2 "other lane items": node 0, replaced by each later node that is farther from the owner while still inside `remove_max`.
pub fn choose_node(nodes: &[[f64; 2]], owner: [f64; 2], remove_max: f64) -> usize {
    let mut best = 0;
    let mut best_d = seg_len(nodes[0], owner);
    for (i, n) in nodes.iter().enumerate().skip(1) {
        let d = seg_len(*n, owner);
        if d > best_d && d <= remove_max {
            (best, best_d) = (i, d);
        }
    }
    best
}

/// Where a lane's chords cross the cross-line through node `n` perpendicular to direction `d` (27.62 item 2): the distance along
/// the lane and the SIGNED lateral key u of the nearest qualifying crossing (a + t e = n + u perp, perp = (-dz, dx)). A chord qualifies when its direction has a positive dot
/// with `d` and its height at the crossing is within `HEIGHT_TOL` of the node.
fn crossing(l: &PLane, n: [f64; 3], d: [f64; 2]) -> Option<(f64, f64)> {
    let perp = [-d[1], d[0]];
    let mut s = 0.0;
    let mut best: Option<(f64, f64)> = None;
    for (i, w) in l.pts.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        let len = seg_len(a, b);
        let e = [b[0] - a[0], b[1] - a[1]];
        // a + t e = n + u perp
        let det = -e[0] * perp[1] + e[1] * perp[0];
        if len > 1e-9 && det.abs() > 1e-9 * len {
            let r = [n[0] - a[0], n[2] - a[1]];
            let t = (-r[0] * perp[1] + r[1] * perp[0]) / det;
            let u = (e[0] * r[1] - e[1] * r[0]) / det;
            let dot = (e[0] * d[0] + e[1] * d[1]) / len;
            let y = l.ys[i] + t.clamp(0.0, 1.0) * (l.ys[i + 1] - l.ys[i]);
            if (-END_TOLERANCE..=1.0 + END_TOLERANCE).contains(&t)
                && u.abs() <= CROSS_HALF * (1.0 + END_TOLERANCE)
                && dot > 0.0
                && (y - n[1]).abs() <= HEIGHT_TOL
                && best.is_none_or(|b| u.abs() < b.1.abs())
            {
                best = Some((s + t.clamp(0.0, 1.0) * len, u));
            }
        }
        s += len;
    }
    best
}

/// The points of every node (27.62): direction `d` and `-d`, where `d` is the node's own direction (`node_dirs`, 27.74 item 3), or with none (zero) the tangent of the chord nearest the node within 10 m
/// (wts-nav keeps no node direction). A point's lanes are the lanes whose chords cross the cross-line, sorted by the signed lateral key ascending (INFERRED, below), then filtered by the length left past the crossing (2.3 items 2, 3). A direction with no lane makes no point.
/// `nodes` are (x, y, z).
pub fn points_of(lanes: &[PLane], nodes: &[[f64; 3]], node_dirs: &[[f64; 2]]) -> Vec<PPoint> {
    let mut out = Vec::new();
    for (ni, &n3) in nodes.iter().enumerate() {
        let n = [n3[0], n3[2]];
        let own = node_dirs.get(ni).copied().filter(|d| d[0].hypot(d[1]) > 0.5).map(|d| { let l = d[0].hypot(d[1]); [d[0] / l, d[1] / l] });
        let mut reference: Option<(f64, [f64; 2])> = None;
        for l in lanes.iter().filter(|_| own.is_none()) {
            for w in l.pts.windows(2) {
                let e = [w[1][0] - w[0][0], w[1][1] - w[0][1]];
                let len = e[0].hypot(e[1]);
                if len < 1e-9 {
                    continue;
                }
                let t = (((n[0] - w[0][0]) * e[0] + (n[1] - w[0][1]) * e[1]) / (len * len)).clamp(0.0, 1.0);
                let dist = (w[0][0] + t * e[0] - n[0]).hypot(w[0][1] + t * e[1] - n[1]);
                if dist <= NODE_SEARCH && reference.is_none_or(|r| dist < r.0) {
                    reference = Some((dist, [e[0] / len, e[1] / len]));
                }
            }
        }
        let Some(d0) = own.or(reference.map(|r| r.1)) else { continue };
        for d in [d0, [-d0[0], -d0[1]]] {
            // Order of the point's lanes: the SIGNED lateral key ascending (27.70 item 5), not nearest first. INFERRED: 27.70 leaves the sign and the
            // last chain open; stock has array[0] = the outer 59.0 m part (own crossing offset 0.029 against 0.0005 / 0.0008, no slot, 0 danger
            // of 38 attempts) and array[1], array[2] = the 56.8 and 57.0 m merging chains (slots on curves 0 and 1; danger 5 of 86, 4 of 332),
            // the heavy draw (index 0 = last entry) on array[2]. At the real item the keys are outer -6.75, 56.8 chain -2.25, 57.0 chain +2.25
            // (perp = (-dz, dx)). A monotone key gives only two orders, ascending [outer, 56.8, 57.0] and descending [57.0, 56.8, outer]; the
            // descending one puts the slot-free outer part on the heavy draw and contradicts the danger counts, so ascending is the only
            // one that fits. Nearest first (the old key) ties both chains at 2.25 and left the outer part last. The 56.8 chain being array[1]
            // follows from the key too, and agrees with the part allocation order read in stock (57.0, 56.8, 59.0, reversed in the array).
            let mut hits: Vec<(f64, usize, f64)> = lanes.iter().enumerate().filter_map(|(i, l)| crossing(l, n3, d).map(|(s, u)| (u, i, s))).collect();
            hits.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (mut kept, mut lens, mut unlinked) = (Vec::new(), Vec::new(), false);
            for (_, i, s) in hits {
                let l = &lanes[i];
                let total: f64 = l.pts.windows(2).map(|w| seg_len(w[0], w[1])).sum();
                let rest = total - s;
                if rest > MIN_REMAIN {
                    let (edge, local) = l.locate(s);
                    kept.push((edge, local));
                    lens.push(total as f32);
                    unlinked |= s < 0.5 && l.unlinked_start;
                } else if l.succ.len() == 1 {
                    if rest + f64::from(l.succ[0].1) > MIN_REMAIN {
                        let (edge, local) = l.locate(s);
                        kept.push((edge, local));
                        lens.push(total as f32);
                    }
                } else {
                    for &(e, len) in l.succ.iter().filter(|x| f64::from(x.1) >= SUCCESSOR_MIN) {
                        kept.push((e, 0.0));
                        lens.push(len);
                    }
                }
            }
            if !kept.is_empty() {
                out.push(PPoint { node: ni, pos: n, dir: [d[0] as f32, d[1] as f32], lanes: kept, lane_len: lens, unlinked });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(edge: u32, pts: &[[f64; 2]], unlinked: bool, succ: &[(u32, f32)]) -> PLane {
        PLane { edge, parts: Vec::new(), pts: pts.to_vec(), ys: vec![0.0; pts.len()], unlinked_start: unlinked, succ: succ.to_vec() }
    }
    fn edges(p: &PPoint) -> Vec<u32> {
        p.lanes.iter().map(|l| l.0).collect()
    }
    fn toward(pts: &[PPoint], z: f32) -> &PPoint {
        pts.iter().find(|p| p.dir[1] * z > 0.0).expect("a point in that direction")
    }

    /// 2.2: node 0 unless a later node is farther and still inside remove_max.
    #[test]
    fn the_farthest_node_inside_remove_max_is_the_candidate() {
        let nodes = [[0.0, 100.0], [0.0, 500.0], [0.0, 900.0]];
        assert_eq!(choose_node(&nodes, [0.0, 0.0], 800.0), 1, "900 m is past remove_max");
        assert_eq!(choose_node(&nodes, [0.0, 0.0], 1000.0), 2);
        assert_eq!(choose_node(&nodes, [0.0, 300.0], 800.0), 2, "600 m from this owner");
    }

    /// 27.62 item 4, item 298263: a 3.2 m part on the cross-line with two same-item successors under 30 m is dropped, the 30.0 m
    /// lane is kept (k = 1); a 14 m lane that starts 3.2 m past the node is not on the cross-line, though a vertex lies within 10 m.
    #[test]
    fn a_node_holds_the_lane_that_crosses_its_cross_line_not_every_lane_near_it_27_62() {
        let lanes = vec![
            lane(1, &[[0.0, 0.0], [0.0, 30.0]], true, &[]),
            lane(2, &[[0.0, -1.0], [0.0, 2.2]], false, &[(5, 12.0), (6, 9.0)]),
            lane(3, &[[3.0, 3.2], [3.0, 17.2]], false, &[]),
            lane(4, &[[-3.0, 3.2], [-3.0, 17.4]], false, &[]),
        ];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0; 2]]);
        assert_eq!(pts.len(), 1, "nothing runs -z");
        assert_eq!(edges(&pts[0]), vec![1], "k = 1: the 30 m lane only");
        assert!(pts[0].dir[1] > 0.0 && pts[0].unlinked);
    }

    /// 27.62 item 4, us_12 (298267) and 189973: three parallel lanes across the cross-line, k = 3, nearest first; a lane running
    /// against the direction, or 5 m higher, is not among them; the opposite direction is its own point.
    #[test]
    fn parallel_lanes_across_the_line_are_all_held_by_lateral_distance_27_62() {
        let mut high = lane(9, &[[7.0, -5.0], [7.0, 52.0]], false, &[]);
        high.ys = vec![5.0, 5.0];
        let lanes = vec![
            lane(1, &[[-3.5, -5.0], [-3.5, 52.0]], false, &[]),
            lane(2, &[[0.0, -5.0], [0.0, 52.0]], false, &[]),
            lane(3, &[[3.5, -5.0], [3.5, 52.0]], false, &[]),
            lane(4, &[[-7.0, 52.0], [-7.0, -60.0]], false, &[]),
            high,
        ];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0; 2]]);
        assert_eq!(pts.len(), 2);
        let p = toward(&pts, 1.0);
        assert_eq!(edges(p), vec![3, 2, 1], "k = 3 (the 5 m high lane is out), signed key ascending: x = 3.5 has key -3.5 (27.70 item 5)");
        assert_eq!(p.lanes[0].1, 5.0, "offset: the crossing is 5 m along the lane");
        assert_eq!(edges(toward(&pts, -1.0)), vec![4]);
    }

    /// 27.70 item 5 (RT-US12-LANE-ORDER), us_12 (298267) node 0 at the stock point order: the outer 59.0 m part first, then the 56.8 and 57.0 m
    /// merging chains (stock array[0], [1], [2]; the heavy draw takes the LAST). Lateral keys of the real item at the cross-line, with the
    /// direction (0, 1), a lane at +x has a negative key (key u of a + t e = n + u (-dz, dx)): outer -6.75, 56.8 chain -2.25, 57.0 chain +2.25. The order is the SIGNED
    /// key ascending, not nearest first: nearest-first gives the two chains (equal distance 2.25, ties by lane index) and the outer part last.
    #[test]
    fn the_outer_part_comes_first_and_a_merging_chain_last_in_a_prefab_points_lane_array_27_70() {
        let lanes = vec![
            lane(46, &[[2.25, -5.0], [2.25, 51.8]], false, &[]),
            lane(47, &[[-2.25, -5.0], [-2.25, 52.0]], false, &[]),
            lane(49, &[[6.75, -5.0], [6.75, 54.0]], false, &[]),
        ];
        let p = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0; 2]]);
        let p = toward(&p, 1.0);
        assert_eq!(edges(p), vec![49, 46, 47], "outer part, 56.8 chain, 57.0 chain: stock array[0..3]");
        assert_eq!(p.lane_len.iter().map(|l| l.round() as i32).collect::<Vec<_>>(), vec![59, 57, 57]);
    }

    /// 27.74 item 3 (RT-X-DIRECTION): the point direction is the map node's own direction, not the tangent of the nearest chord. A short stub
    /// along x lies on the node; the node faces +z, so the cross-line runs along x and the 57 m lane 20 m to the side (running +z) is on it.
    #[test]
    fn the_node_own_direction_sets_the_cross_line_27_74() {
        let lanes = vec![lane(1, &[[20.0, -5.0], [20.0, 52.0]], false, &[]), lane(2, &[[-1.0, 0.0], [1.0, 0.0]], false, &[])];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(edges(toward(&pts, 1.0)), vec![1]);
        assert_eq!(pts.iter().filter(|p| p.dir[1] > 0.0).count(), 1);
        let chord = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0; 2]]);
        assert!(chord.iter().all(|p| p.dir[1].abs() < 0.5), "no node direction: the chord tangent (along x) is the fallback");
    }

    /// 27.62 item 3 on 298261: 14.0 m lane (15 m or less past the point) with one same-item successor stays (14 + 20 > 15), the
    /// 3.2 m part with two short successors goes: k = 1.
    #[test]
    fn a_short_lane_stays_with_one_successor_and_goes_with_two_short_ones_27_62() {
        let lanes = vec![lane(1, &[[0.0, 0.0], [0.0, 14.0]], false, &[(7, 20.0)]), lane(2, &[[2.0, -1.0], [2.0, 2.2]], false, &[(5, 12.0), (6, 9.0)])];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0; 2]]);
        assert_eq!(edges(toward(&pts, 1.0)), vec![1], "k = 1");
        let lone = vec![lane(1, &[[0.0, 0.0], [0.0, 14.0]], false, &[])];
        assert!(points_of(&lone, &[[0.0, 0.0, 0.0]], &[[0.0; 2]]).iter().all(|p| p.dir[1] < 0.0 || p.lanes.is_empty()), "14 m, no successor: no point");
    }

    /// 27.62 item 3: with several successors each one of 30 m or more is inserted in place of the short lane.
    #[test]
    fn several_successors_replace_a_short_lane_when_they_are_30_m_or_more_27_62() {
        let lanes = vec![lane(1, &[[0.0, -1.0], [0.0, 3.0]], false, &[(5, 40.0), (6, 29.0), (7, 31.0)])];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0; 2]]);
        let p = toward(&pts, 1.0);
        assert_eq!(p.lanes, vec![(5, 0.0), (7, 0.0)]);
        assert_eq!(p.lane_len, vec![40.0, 31.0]);
    }
}

#[cfg(test)]
mod chain_tests {
    use super::*;

    /// 27.75 item 2 on the shape of item 298266: 228023 forks into two routes that both count it; 228039 merges two routes and starts its own; a curve
    /// whose only predecessor lies outside the item is an entry; a curve leading outside is an exit.
    #[test]
    fn a_fork_does_not_cut_a_route_and_the_shared_curve_counts_in_each_27_75() {
        let succ = |e: u32| match e {
            1 => vec![2],
            2 => vec![3],
            3 => vec![4],
            4 => vec![100],
            5 => vec![6, 7],
            6 | 7 => vec![8],
            8 => vec![99],
            _ => vec![],
        };
        let mut r = routes(&[1, 2, 3, 4, 5, 6, 7, 8], succ);
        r.sort();
        assert_eq!(r, vec![vec![1, 2, 3, 4], vec![5, 6], vec![5, 7], vec![8]]);
        let ring = |e: u32| vec![if e == 1 { 2 } else { 1 }];
        assert_eq!(routes(&[1, 2], ring), vec![vec![1, 2]]);
    }

    /// 27.56 on the shape of us_12 at spot a: two three-curve chains that merge into one curve, and a lone curve leaving the item.
    #[test]
    fn curves_chain_until_a_merge_a_branch_or_the_item_ends() {
        // 1 -> 2 -> 3 -> 7, 4 -> 5 -> 6 -> 7 (7 has two predecessors), 8 -> 99 (outside), 9 -> 10 and 11 (a branch).
        let succ = |e: u32| match e {
            1 => vec![2],
            2 => vec![3],
            3 | 6 => vec![7],
            4 => vec![5],
            5 => vec![6],
            7 => vec![100],
            8 => vec![99],
            9 => vec![10, 11],
            _ => vec![],
        };
        let c = chains(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11], succ);
        assert_eq!(c, vec![vec![1, 2, 3], vec![4, 5, 6], vec![7], vec![8], vec![9], vec![10], vec![11]]);
    }
}
