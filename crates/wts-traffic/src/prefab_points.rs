//! Spawn points of prefab items (traffic-complete 2.2 "other lane items", 2.3, 27.38). A prefab's candidate is one of its
//! nodes (the farthest from the owner that is still inside remove_max); the lanes of the point are the lane parts whose curve
//! chords cross a cross-line through the node, perpendicular to the point direction (27.62), then the 15 m / same-item
//! successor / 30 m filter. The node set is the item's own map nodes (wts-nav `prefab_nodes`, 27.55).

/// The length that must remain past the point (2.3 item 2) and the length a successor needs to replace a short lane (2.3 item 3).
pub const MIN_REMAIN: f64 = 15.0;
pub const SUCCESSOR_MIN: f64 = 30.0;
/// Half-length of the cross-line (27.85 item 1, read from code).
pub const CROSS_HALF: f64 = 27.0;
/// Both the chord and the cross-line extend this fraction past their ends (27.62 item 2).
pub const END_TOLERANCE: f64 = 0.06;
/// A lane qualifies only within this height difference of the node (27.62 item 2).
pub const HEIGHT_TOL: f64 = 4.0;
/// 27.85 item 3: a chord whose raw cross product with the 54 m line is below this is near parallel.
const PARALLEL_MIN: f64 = 0.06;
/// 27.85 items 5 to 7: hits kept, the squared bundle gap (4.6 m), the 15 degree direction cosine.
const MAX_HITS: usize = 6;
const BUNDLE_GAP2: f64 = 21.16;
const SAME_DIR_DOT: f64 = 0.9659258;

#[derive(Clone)]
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
    /// Index nibble of the lane's flag word (27.86 items 1, 3): points sort stably by it. 0 until wts-nav carries the node lane slots (open RT-NIBBLE-FEED).
    pub nibble: u8,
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

/// One taken curve of a lane at a point (27.85 items 3 to 5): the offset along the lane, the projected point, the curve direction there.
#[derive(Clone, Copy)]
struct Hit {
    lane: usize,
    offset: f64,
    at: [f64; 2],
    dir: [f64; 2],
    d2: f64,
}

/// The vertex index range of each curve of a lane (27.56): a curve runs from the vertex at its start distance to the vertex at the next one's.
fn curve_ranges(l: &PLane) -> Vec<(usize, usize)> {
    let mut cum = vec![0.0];
    for w in l.pts.windows(2) {
        cum.push(cum.last().unwrap() + seg_len(w[0], w[1]));
    }
    let vertex_at = |s: f64| (0..cum.len()).min_by(|&a, &b| (cum[a] - s).abs().total_cmp(&(cum[b] - s).abs())).unwrap_or(0);
    let mut starts: Vec<usize> = if l.parts.is_empty() { vec![0] } else { l.parts.iter().map(|p| vertex_at(p.1)).collect() };
    starts.push(l.pts.len() - 1);
    starts.windows(2).filter(|w| w[1] > w[0]).map(|w| (w[0], w[1])).collect()
}

/// 27.85 items 3 and 4: the first curve of the lane whose start-to-end chord crosses the cross-line (point `n` +- 27 m along `perp`), within 4 m
/// of the point's height and running with `d`; the hit is the crossing projected onto the curve.
fn first_hit(lane: usize, l: &PLane, n: [f64; 3], d: [f64; 2], perp: [f64; 2]) -> Option<Hit> {
    let a = [n[0] - CROSS_HALF * perp[0], n[2] - CROSS_HALF * perp[1]];
    let lv = [2.0 * CROSS_HALF * perp[0], 2.0 * CROSS_HALF * perp[1]];
    let part_len: f64 = l.pts.windows(2).map(|w| seg_len(w[0], w[1])).sum();
    let mut cum = vec![0.0];
    for w in l.pts.windows(2) {
        cum.push(cum.last().unwrap() + seg_len(w[0], w[1]));
    }
    for (i0, i1) in curve_ranges(l) {
        let (p0, p1) = (l.pts[i0], l.pts[i1]);
        let cv = [p1[0] - p0[0], p1[1] - p0[1]];
        let cross = lv[0] * cv[1] - lv[1] * cv[0];
        if cross.abs() < PARALLEL_MIN {
            continue;
        }
        let r = [p0[0] - a[0], p0[1] - a[1]];
        let t1 = (r[0] * cv[1] - r[1] * cv[0]) / cross;
        let t2 = (r[0] * lv[1] - r[1] * lv[0]) / cross;
        if !(-END_TOLERANCE..=1.0 + END_TOLERANCE).contains(&t1) || !(-END_TOLERANCE..=1.0 + END_TOLERANCE).contains(&t2) {
            continue;
        }
        let t1 = t1.max(0.0);
        let x = [a[0] + t1 * lv[0], a[1] + t1 * lv[1]];
        // nearest point of the curve's polyline to the crossing
        let mut best: Option<(f64, usize, f64)> = None;
        for i in i0..i1 {
            let (u, v) = (l.pts[i], l.pts[i + 1]);
            let e = [v[0] - u[0], v[1] - u[1]];
            let len2 = e[0] * e[0] + e[1] * e[1];
            let t = if len2 < 1e-12 { 0.0 } else { (((x[0] - u[0]) * e[0] + (x[1] - u[1]) * e[1]) / len2).clamp(0.0, 1.0) };
            let q = [u[0] + t * e[0], u[1] + t * e[1]];
            let dist2 = (q[0] - x[0]).powi(2) + (q[1] - x[1]).powi(2);
            if best.is_none_or(|b| dist2 < b.0) {
                best = Some((dist2, i, t));
            }
        }
        let Some((_, i, t)) = best else { continue };
        let (u, v) = (l.pts[i], l.pts[i + 1]);
        let e = [v[0] - u[0], v[1] - u[1]];
        let len = e[0].hypot(e[1]);
        if len < 1e-9 {
            continue;
        }
        let dir = [e[0] / len, e[1] / len];
        let y = l.ys[i] + t * (l.ys[i + 1] - l.ys[i]);
        if (y - n[1]).abs() > HEIGHT_TOL || dir[0] * d[0] + dir[1] * d[1] <= 0.0 {
            continue;
        }
        let at = [u[0] + t * e[0], u[1] + t * e[1]];
        let offset = (cum[i] + t * len).clamp(0.0, part_len);
        let d2 = (at[0] - n[0]).powi(2) + (at[1] - n[2]).powi(2);
        return Some(Hit { lane, offset, at, dir, d2 });
    }
    None
}

/// 27.85 items 5 to 7: the lookup output of one point, side 0 then side 1, nearest first within a side. Lane index and offset along that lane.
fn lanes_at(lanes: &[PLane], n3: [f64; 3], d: [f64; 2]) -> Vec<(usize, f64)> {
    let perp = [-d[1], d[0]];
    let n = [n3[0], n3[2]];
    let mut hits: Vec<Hit> = lanes.iter().enumerate().filter_map(|(i, l)| first_hit(i, l, n3, d, perp)).collect();
    hits.sort_by(|a, b| a.d2.total_cmp(&b.d2));
    hits.truncate(MAX_HITS);
    // open: RUN RT-CROSS-SIDE. Which end of the cross-line is side 0 is not read (the decompile builds the end points from the node rotation in a
    // form that does not reduce to a plain perpendicular), so the groups are split by the sign of the lateral offset (a hit on the point joins the
    // nearest hit's group), which needs no sign. When both groups have hits they are emitted merged by hit distance, one sign-free order; a one-sided
    // point is unchanged.
    let lateral = |h: &Hit| (h.at[0] - n[0]) * perp[0] + (h.at[1] - n[1]) * perp[1];
    let reference = hits.iter().map(lateral).find(|l| l.abs() > 1e-6).unwrap_or(0.0);
    let side = |h: &Hit| usize::from(lateral(h).abs() > 1e-6 && lateral(h) * reference < 0.0);
    if let Some(&near) = hits.first() {
        let ns = side(&near);
        let clear = hits.iter().find(|h| side(h) != ns && h.dir[0] * near.dir[0] + h.dir[1] * near.dir[1] < SAME_DIR_DOT).map(|h| side(h));
        if let Some(c) = clear {
            hits.retain(|h| side(h) != c);
        }
    }
    let mut kept: [Vec<Hit>; 2] = [Vec::new(), Vec::new()];
    for s in 0..2 {
        let mut first: Option<Hit> = None;
        let mut prev: Option<Hit> = None;
        for h in hits.iter().filter(|h| side(h) == s) {
            if let (Some(f), Some(p)) = (first, prev) {
                let dist2 = (h.at[0] - p.at[0]).powi(2) + (h.at[1] - p.at[1]).powi(2);
                let turned = h.dir[0] * f.dir[0] + h.dir[1] * f.dir[1] < SAME_DIR_DOT;
                                if dist2 > BUNDLE_GAP2 || (turned && dist2 > 1.0) {
                    break;
                }
            }
            first.get_or_insert(*h);
            prev = Some(*h);
            kept[s].push(*h);
        }
    }
    let all: Vec<Hit> = if kept[0].is_empty() || kept[1].is_empty() { kept.concat() } else { let mut m = kept.concat(); m.sort_by(|a, b| a.d2.total_cmp(&b.d2).then(a.lane.cmp(&b.lane))); m };
    all.iter().map(|h| (h.lane, h.offset)).collect()
}

/// The points of every node (27.85, 27.86, 27.87): direction `d` and `-d`, where `d` is the map node's stored direction (`node_dirs`); a node with none
/// (zero) makes no point (27.87 item 3). A point's lanes are the 27.85 lookup output, sorted stably by the lane's index nibble (27.86), then filtered by
/// the length left past the crossing (2.3 items 2, 3). `nodes` are (x, y, z).
pub fn points_of(lanes: &[PLane], nodes: &[[f64; 3]], node_dirs: &[[f64; 2]]) -> Vec<PPoint> {
    let mut out = Vec::new();
    for (ni, &n3) in nodes.iter().enumerate() {
        let n = [n3[0], n3[2]];
        let Some(d0) = node_dirs.get(ni).copied().filter(|d| d[0].hypot(d[1]) > 0.5).map(|d| {
            let l = d[0].hypot(d[1]);
            [d[0] / l, d[1] / l]
        }) else {
            continue;
        };
        for d in [d0, [-d0[0], -d0[1]]] {
            let mut hits = lanes_at(lanes, n3, d);
            hits.sort_by_key(|&(i, _)| lanes[i].nibble);
            let (mut kept, mut lens, mut unlinked) = (Vec::new(), Vec::new(), false);
            for (i, s) in hits {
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
                } else if let Some(&(e, len)) = l.succ.iter().rev().find(|x| f64::from(x.1) >= SUCCESSOR_MIN) {
                    // 27.76 item 5: with several successors the lane itself is dropped and the last spawnable one of 30 m or more takes its slot.
                    kept.push((e, 0.0));
                    lens.push(len);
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
        PLane { edge, parts: Vec::new(), pts: pts.to_vec(), ys: vec![0.0; pts.len()], unlinked_start: unlinked, succ: succ.to_vec(), nibble: 0 }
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
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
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
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(pts.len(), 2);
        let p = toward(&pts, 1.0);
        assert_eq!(edges(p), vec![2, 1, 3], "k = 3 (the 5 m high lane is out); side 0 = the nearest hit's side (RT-CROSS-SIDE open): the lane on the point, then x = -3.5 ties with +3.5 by lane order");
        assert_eq!(p.lanes[0].1, 5.0, "offset: the crossing is 5 m along the lane");
        assert_eq!(edges(toward(&pts, -1.0)), vec![4]);
    }

    /// us_12 (298267) node 0: three lanes at the cross-line (outer +6.75, chains +2.25 and -2.25). Two-sided points are merged by distance (open RT-CROSS-SIDE);
    /// stock's array order (outer part first) comes from the lane nibbles (27.86), not yet fed (open RT-NIBBLE-FEED).
    #[test]
    fn the_outer_part_comes_first_and_a_merging_chain_last_in_a_prefab_points_lane_array_27_70() {
        let lanes = vec![
            lane(46, &[[2.25, -5.0], [2.25, 51.8]], false, &[]),
            lane(47, &[[-2.25, -5.0], [-2.25, 52.0]], false, &[]),
            lane(49, &[[6.75, -5.0], [6.75, 54.0]], false, &[]),
        ];
        let p = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        let p = toward(&p, 1.0);
        assert_eq!(edges(p), vec![46, 47, 49], "open RT-CROSS-SIDE: both sides merged by hit distance (ties by lane index), no nibble yet");
        assert_eq!(p.lane_len.iter().map(|l| l.round() as i32).collect::<Vec<_>>(), vec![57, 57, 59]);
    }

    /// 27.74 item 3 (RT-X-DIRECTION): the point direction is the map node's own direction, not the tangent of the nearest chord. A short stub
    /// along x lies on the node; the node faces +z, so the cross-line runs along x and the 57 m lane 20 m to the side (running +z) is on it.
    #[test]
    fn the_node_own_direction_sets_the_cross_line_27_87() {
        let lanes = vec![lane(1, &[[20.0, -5.0], [20.0, 52.0]], false, &[]), lane(2, &[[-1.0, 0.0], [1.0, 0.0]], false, &[])];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(edges(toward(&pts, 1.0)), vec![1]);
        assert_eq!(pts.iter().filter(|p| p.dir[1] > 0.0).count(), 1);
    }

    /// 27.87 item 3: a node with no stored direction makes no point (no chord-tangent stand-in).
    #[test]
    fn a_node_with_no_stored_direction_makes_no_point_27_87() {
        let lanes = vec![lane(1, &[[0.0, -5.0], [0.0, 52.0]], false, &[])];
        assert!(points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0; 2]]).is_empty());
        assert!(points_of(&lanes, &[[0.0, 0.0, 0.0]], &[]).is_empty());
    }

    /// 27.85 item 1: the cross-line is 27 m each side; a lane 32 m off (27 m plus the 0.06 end slack) is not on it, one 26 m off is.
    #[test]
    fn the_cross_line_is_27_m_each_side_27_85() {
        let lanes = vec![lane(1, &[[26.0, -5.0], [26.0, 52.0]], false, &[]), lane(2, &[[-32.0, -5.0], [-32.0, 52.0]], false, &[])];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(edges(toward(&pts, 1.0)), vec![1]);
    }

    /// 27.85 item 5: at most 6 hits, the nearest ones.
    #[test]
    fn at_most_six_hits_the_nearest_27_85() {
        let lanes: Vec<PLane> = (0..8).map(|i| lane(i, &[[i as f64 * 3.0, -5.0], [i as f64 * 3.0, 52.0]], false, &[])).collect();
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(toward(&pts, 1.0).lanes.len(), 6);
        assert!(!edges(toward(&pts, 1.0)).contains(&7));
    }

    /// 27.85 item 7: a hit more than 4.6 m past the previous kept one ends its side.
    #[test]
    fn a_gap_over_4_6_m_ends_the_side_27_85() {
        let lanes = vec![
            lane(1, &[[0.0, -5.0], [0.0, 52.0]], false, &[]),
            lane(2, &[[4.5, -5.0], [4.5, 52.0]], false, &[]),
            lane(3, &[[9.2, -5.0], [9.2, 52.0]], false, &[]),
        ];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(edges(toward(&pts, 1.0)), vec![1, 2], "lane 1 on the point, lane 2 4.5 m on; lane 3 is 4.7 m past lane 2 and ends the side");
    }

    /// 27.85 item 6: the far side is cleared when its first hit runs 15 degrees or more off the nearest hit's direction.
    #[test]
    fn a_far_side_hit_turned_15_degrees_clears_that_side_27_85() {
        let lanes = vec![
            lane(1, &[[2.0, -5.0], [2.0, 52.0]], false, &[]),
            lane(2, &[[-2.0, -5.0], [-22.0, 52.0]], false, &[]),
        ];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(edges(toward(&pts, 1.0)), vec![1]);
    }

    /// 27.85 items 3 and 4: curves are tested by their own chord; the crossing on the second curve of a lane gives the offset along the whole part.
    #[test]
    fn a_later_curve_of_a_part_holds_the_crossing_27_85() {
        let mut l = lane(1, &[[0.0, -10.0], [0.0, -2.0], [0.0, 10.0], [0.0, 40.0]], false, &[]);
        l.parts = vec![(1, 0.0), (2, 8.0)];
        let pts = points_of(&[l], &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(toward(&pts, 1.0).lanes, vec![(2, 2.0)]);
        assert_eq!(toward(&pts, 1.0).lane_len, vec![50.0]);
    }

    /// 27.86: kept lanes sort stably by the lane's index nibble, ties keep the 27.85 order.
    #[test]
    fn lanes_sort_by_index_nibble_ties_keep_lookup_order_27_86() {
        let mut a = lane(1, &[[0.0, -5.0], [0.0, 52.0]], false, &[]);
        let mut b = lane(2, &[[3.0, -5.0], [3.0, 52.0]], false, &[]);
        let mut c = lane(3, &[[-3.0, -5.0], [-3.0, 52.0]], false, &[]);
        let d = lane(4, &[[6.0, -5.0], [6.0, 52.0]], false, &[]);
        (a.nibble, b.nibble, c.nibble) = (2, 3, 1);
        let pts = points_of(&[a, b, c, d], &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(edges(toward(&pts, 1.0)), vec![4, 3, 1, 2], "lookup order [2, 4, 1, 3] sorted by nibble: 4 (0), 3 (1), 1 (2), 2 (3)");
    }

    /// 27.62 item 3 on 298261: 14.0 m lane (15 m or less past the point) with one same-item successor stays (14 + 20 > 15), the
    /// 3.2 m part with two short successors goes: k = 1.
    #[test]
    fn a_short_lane_stays_with_one_successor_and_goes_with_two_short_ones_27_62() {
        let lanes = vec![lane(1, &[[0.0, 0.0], [0.0, 14.0]], false, &[(7, 20.0)]), lane(2, &[[2.0, -1.0], [2.0, 2.2]], false, &[(5, 12.0), (6, 9.0)])];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        assert_eq!(edges(toward(&pts, 1.0)), vec![1], "k = 1");
        let lone = vec![lane(1, &[[0.0, 0.0], [0.0, 14.0]], false, &[])];
        assert!(points_of(&lone, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]).iter().all(|p| p.dir[1] < 0.0 || p.lanes.is_empty()), "14 m, no successor: no point");
    }

    /// 27.76 item 5 (27.62 item 3): with several successors the short lane is dropped and the last one of 30 m or more takes its slot.
    #[test]
    fn several_successors_replace_a_short_lane_when_they_are_30_m_or_more_27_62() {
        let lanes = vec![lane(1, &[[0.0, -1.0], [0.0, 3.0]], false, &[(5, 40.0), (6, 29.0), (7, 31.0)])];
        let pts = points_of(&lanes, &[[0.0, 0.0, 0.0]], &[[0.0, 1.0]]);
        let p = toward(&pts, 1.0);
        assert_eq!(p.lanes, vec![(7, 0.0)]);
        assert_eq!(p.lane_len, vec![31.0]);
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
