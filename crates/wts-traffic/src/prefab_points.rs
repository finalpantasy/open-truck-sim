//! Spawn points of prefab items (traffic-complete 2.2 "other lane items", 2.3, 27.38). A prefab's candidate is one of its
//! nodes (the farthest from the owner that is still inside remove_max); the lanes of the point are the item's lanes passing
//! within 10 m of that node in the point's direction with more than 15 m left past it. The node set is the item's own map nodes
//! (wts-nav `prefab_nodes`, 27.55).

/// Search radius around a node for lanes (2.3 item 1) and the length that must remain past the point (2.3 item 2).
pub const NODE_SEARCH: f64 = 10.0;
pub const MIN_REMAIN: f64 = 15.0;

/// One lane of a prefab item: its polyline (world x, z), its edge and whether nothing leads into it.
pub struct PLane {
    /// The lane's first curve.
    pub edge: u32,
    /// Every curve of the lane with the distance along the lane where it starts (first: 0); empty for a one-curve lane.
    pub parts: Vec<(u32, f64)>,
    pub pts: Vec<[f64; 2]>,
    pub unlinked_start: bool,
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

/// The points of every node: lanes within 10 m of the node, split by direction at the nearest vertex, kept with more than 15 m
/// remaining past it (2.3 items 1, 2; the one-successor case of item 3 is not built). A direction with no lane makes no point.
pub fn points_of(lanes: &[PLane], nodes: &[[f64; 2]]) -> Vec<PPoint> {
    let mut out = Vec::new();
    for (ni, &n) in nodes.iter().enumerate() {
        // (edge, s, tangent, unlinked start at the node)
        let mut near: Vec<(u32, f32, [f64; 2], bool, f32)> = Vec::new();
        for l in lanes {
            let mut s = 0.0;
            let total: f64 = l.pts.windows(2).map(|w| seg_len(w[0], w[1])).sum();
            let mut best: Option<(f64, f64, usize)> = None;
            for (i, p) in l.pts.iter().enumerate() {
                let d = seg_len(*p, n);
                if d <= NODE_SEARCH && best.is_none_or(|b| d < b.0) {
                    best = Some((d, s, i));
                }
                if i + 1 < l.pts.len() {
                    s += seg_len(*p, l.pts[i + 1]);
                }
            }
            let Some((_, s, i)) = best else { continue };
            let (a, b) = if i + 1 < l.pts.len() { (l.pts[i], l.pts[i + 1]) } else { (l.pts[i - 1], l.pts[i]) };
            let len = seg_len(a, b).max(1e-9);
            if total - s > MIN_REMAIN {
                let (edge, local) = l.locate(s);
                near.push((edge, local, [(b[0] - a[0]) / len, (b[1] - a[1]) / len], i == 0 && l.unlinked_start, total as f32));
            }
        }
        let Some(&(_, _, reference, _, _)) = near.first() else { continue };
        for same in [true, false] {
            let group: Vec<_> = near.iter().filter(|x| (x.2[0] * reference[0] + x.2[1] * reference[1] >= 0.0) == same).collect();
            let Some(first) = group.first() else { continue };
            out.push(PPoint { node: ni, pos: n, dir: [first.2[0] as f32, first.2[1] as f32], lanes: group.iter().map(|x| (x.0, x.1)).collect(), lane_len: group.iter().map(|x| x.4).collect(), unlinked: group.iter().any(|x| x.3) });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(edge: u32, a: [f64; 2], b: [f64; 2], unlinked: bool) -> PLane {
        PLane { edge, parts: Vec::new(), pts: vec![a, b], unlinked_start: unlinked }
    }

    /// 2.2: node 0 unless a later node is farther and still inside remove_max.
    #[test]
    fn the_farthest_node_inside_remove_max_is_the_candidate() {
        let nodes = [[0.0, 100.0], [0.0, 500.0], [0.0, 900.0]];
        assert_eq!(choose_node(&nodes, [0.0, 0.0], 800.0), 1, "900 m is past remove_max");
        assert_eq!(choose_node(&nodes, [0.0, 0.0], 1000.0), 2);
        assert_eq!(choose_node(&nodes, [0.0, 300.0], 800.0), 2, "600 m from this owner");
    }

    /// 2.3: lanes within 10 m of the node, 15 m or less left past it: dropped; ascending order kept; opposite directions are
    /// two points.
    #[test]
    fn lanes_at_a_node_need_more_than_15_m_past_it() {
        let lanes = vec![lane(1, [0.0, 0.0], [0.0, 40.0], true), lane(2, [3.0, 0.0], [3.0, 14.0], false), lane(3, [0.0, 40.0], [0.0, 0.0], false)];
        let nodes = [[0.0, 0.0], [0.0, 40.0], [3.0, 0.0], [3.0, 14.0]];
        let pts = points_of(&lanes, &nodes);
        let p = pts.iter().find(|p| p.node == 0).expect("lane 1 runs +z from node 0");
        assert_eq!(p.lanes.iter().map(|l| l.0).collect::<Vec<_>>(), vec![1], "node 0: lane 1 only (lane 2 is 14 m, lane 3 ends here)");
        assert!(p.dir[1] > 0.0 && p.unlinked);
        assert!(pts.iter().all(|p| p.lanes.iter().all(|l| l.0 != 2)), "14 m lane: no point");
        let q = pts.iter().find(|p| p.node == 1).expect("lane 3 runs -z from node 1");
        assert!(q.dir[1] < 0.0 && !q.unlinked && q.lanes == vec![(3, 0.0)]);
    }
}

#[cfg(test)]
mod chain_tests {
    use super::*;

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
